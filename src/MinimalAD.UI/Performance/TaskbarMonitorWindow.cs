using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Drawing.Text;
using System.Runtime.InteropServices;
using System.Windows.Automation;
using Microsoft.Win32;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using MinimalAD.UI.Localization;
using WinForms = System.Windows.Forms;
using static MinimalAD.UI.Performance.TaskbarWin32;

namespace MinimalAD.UI.Performance;

/// <summary>
/// Ultra-lightweight native Win32/GDI+ layered taskbar performance monitor strip.
/// Supports Windows 11 taskbar SetParent embedding (no Explorer modification / no DLL injection),
/// automatic fallback to Floating Docked mode, per-monitor DPI scaling, Light/Dark themes,
/// Explorer restart auto-recovery, and Compact / Standard / Graph display modes.
/// </summary>
public sealed class TaskbarMonitorWindow : WinForms.Form
{
    private readonly bool _isPrimary;
    private readonly PerformanceMonitorService _monitorService;
    private readonly ThemeDetector _themeDetector;
    private readonly uint _taskbarCreatedMsg;

    private IntPtr _targetTaskbarHwnd;
    private IntPtr _powerNotifyHandle;
    private bool _isEmbedded;
    private bool _embedRejectedFallback;
    private bool _isHovered;
    private bool _isDragging;
    private Point _dragStartScreen;
    private Point _dragStartWindow;

    private PerformanceMonitorConfig _config;
    private IReadOnlyList<PerfMetricKind> _orderedMetrics;
    private PerformanceSnapshot? _latestSnapshot;

    // Reusable offscreen DIB section & cached GDI+ objects (zero per-tick GDI/font/DC allocations!)
    private IntPtr _memDc;
    private IntPtr _oldDibBitmap;
    private IntPtr _dibHBitmap;
    private IntPtr _dibBits;
    private Bitmap? _surfaceBitmap;
    private Graphics? _surfaceGraphics;
    private int _surfaceW;
    private int _surfaceH;
    private Font? _cachedLabelFont;
    private Font? _cachedValueFont;
    private string _cachedFontFamily = string.Empty;
    private float _cachedLabelFontPx;
    private float _cachedValueFontPx;
    private readonly Dictionary<int, SolidBrush> _brushCache = new(16);
    private readonly Dictionary<long, Pen> _penCache = new(16);
    private readonly Dictionary<(string Hex, bool IsLight), Color> _colorCache = new(16);
    private readonly PerfHistoryPoint[] _sparkScratch = new PerfHistoryPoint[32];
    private readonly PointF[] _graphPtsScratch = new PointF[32];
    private readonly ResolvedMetric[] _resolvedScratch = new ResolvedMetric[8];
    private readonly System.Text.StringBuilder _sigBuilder = new(96);
    private string _lastRenderSignature = string.Empty;
    private bool _forceRedraw = true;
    private IntPtr _cachedTrayNotifyHwnd;

    // Last applied window geometry (skip redundant SetWindowPos calls)
    private int _lastAppliedX = int.MinValue;
    private int _lastAppliedY = int.MinValue;
    private int _lastAppliedW;
    private int _lastAppliedH;
    private bool _lastAppliedEmbedded;
    private IntPtr _lastAppliedParent;

    // Cached Windows 11 right-side taskbar obstacle (e.g. Weather / WidgetsButton when taskbar is left-aligned)
    private int? _cachedRightObstacleLeftPx;
    private bool _uiaProbeCompleted;
    private long _lastUiaProbeTicks;
    private int _uiaProbeInFlight;

    // Context menu items
    private readonly WinForms.ContextMenuStrip _contextMenu;
    private readonly WinForms.ToolStripMenuItem _menuDetail;
    private readonly WinForms.ToolStripMenuItem _menuModeCompact;
    private readonly WinForms.ToolStripMenuItem _menuModeStandard;
    private readonly WinForms.ToolStripMenuItem _menuModeGraph;
    private readonly WinForms.ToolStripMenuItem _menuPlaceEmbedded;
    private readonly WinForms.ToolStripMenuItem _menuPlaceFloating;
    private readonly WinForms.ToolStripMenuItem _menuPlaceTrayOnly;
    private readonly WinForms.ToolStripMenuItem _menuResetPos;
    private readonly WinForms.ToolStripMenuItem _menuTaskMgr;
    private readonly WinForms.ToolStripMenuItem _menuSettings;
    private readonly WinForms.ToolStripMenuItem _menuOpenMain;

    private readonly WinForms.Timer _healthTimer;

    public TaskbarMonitorWindow(
        PerformanceMonitorService monitorService,
        ThemeDetector themeDetector,
        bool isPrimary,
        IntPtr secondaryTaskbarHwnd = default)
    {
        _monitorService = monitorService;
        _themeDetector = themeDetector;
        _isPrimary = isPrimary;
        _targetTaskbarHwnd = isPrimary ? FindWindowW("Shell_TrayWnd", null) : secondaryTaskbarHwnd;
        _config = monitorService.GetConfigSnapshot();
        _orderedMetrics = _config.GetOrderedEnabledMetrics();
        _taskbarCreatedMsg = RegisterWindowMessageW("TaskbarCreated");

        FormBorderStyle = WinForms.FormBorderStyle.None;
        ShowInTaskbar = false;
        StartPosition = WinForms.FormStartPosition.Manual;
        ControlBox = false;
        Text = "MinimalAD Taskbar Performance Monitor";
        Cursor = WinForms.Cursors.Hand;

        // Context menu
        _contextMenu = new WinForms.ContextMenuStrip();
        _menuDetail = new WinForms.ToolStripMenuItem("", null, (_, _) => RaiseLeftClick());
        _menuModeCompact = new WinForms.ToolStripMenuItem("", null, (_, _) => ModeChangeRequested?.Invoke(TaskbarDisplayMode.Compact));
        _menuModeStandard = new WinForms.ToolStripMenuItem("", null, (_, _) => ModeChangeRequested?.Invoke(TaskbarDisplayMode.Standard));
        _menuModeGraph = new WinForms.ToolStripMenuItem("", null, (_, _) => ModeChangeRequested?.Invoke(TaskbarDisplayMode.Graph));
        _menuPlaceEmbedded = new WinForms.ToolStripMenuItem("", null, (_, _) => PlacementChangeRequested?.Invoke(TaskbarPlacementMode.TaskbarEmbedded));
        _menuPlaceFloating = new WinForms.ToolStripMenuItem("", null, (_, _) => PlacementChangeRequested?.Invoke(TaskbarPlacementMode.FloatingDocked));
        _menuPlaceTrayOnly = new WinForms.ToolStripMenuItem("", null, (_, _) => PlacementChangeRequested?.Invoke(TaskbarPlacementMode.TrayOnly));
        _menuResetPos = new WinForms.ToolStripMenuItem("", null, (_, _) => ResetFloatingPositionRequested?.Invoke());
        _menuTaskMgr = new WinForms.ToolStripMenuItem("", null, (_, _) => OpenTaskManagerRequested?.Invoke());
        _menuSettings = new WinForms.ToolStripMenuItem("", null, (_, _) => OpenSettingsRequested?.Invoke());
        _menuOpenMain = new WinForms.ToolStripMenuItem("", null, (_, _) => OpenMainWindowRequested?.Invoke());

        _contextMenu.Items.Add(_menuDetail);
        _contextMenu.Items.Add(new WinForms.ToolStripSeparator());
        _contextMenu.Items.Add(_menuModeCompact);
        _contextMenu.Items.Add(_menuModeStandard);
        _contextMenu.Items.Add(_menuModeGraph);
        _contextMenu.Items.Add(new WinForms.ToolStripSeparator());
        _contextMenu.Items.Add(_menuPlaceEmbedded);
        _contextMenu.Items.Add(_menuPlaceFloating);
        _contextMenu.Items.Add(_menuPlaceTrayOnly);
        _contextMenu.Items.Add(_menuResetPos);
        _contextMenu.Items.Add(new WinForms.ToolStripSeparator());
        _contextMenu.Items.Add(_menuTaskMgr);
        _contextMenu.Items.Add(_menuSettings);
        _contextMenu.Items.Add(_menuOpenMain);

        ApplyLocalizedMenuText();

        // Low-frequency taskbar attachment / position health check (every 3s, < 0.001% CPU)
        _healthTimer = new WinForms.Timer { Interval = 3000 };
        _healthTimer.Tick += (_, _) => EnsureAttachedAndPositioned();

        LocalizationManager.LanguageChanged += OnLanguageChanged;
        _themeDetector.ThemeChanged += OnThemeChanged;
    }

    public event Action<Rectangle, uint>? LeftClicked;
    public event Action<TaskbarDisplayMode>? ModeChangeRequested;
    public event Action<TaskbarPlacementMode>? PlacementChangeRequested;
    public event Action? ResetFloatingPositionRequested;
    public event Action<int, int>? FloatingPositionChanged;
    public event Action? OpenTaskManagerRequested;
    public event Action? OpenSettingsRequested;
    public event Action? OpenMainWindowRequested;
    public event Action<bool>? DisplayPowerStateChanged;
    public event Action? ExplorerRestarted;

    public bool IsCurrentlyEmbedded => _isEmbedded;
    public IntPtr TargetTaskbarHwnd => _targetTaskbarHwnd;

    protected override WinForms.CreateParams CreateParams
    {
        get
        {
            var cp = base.CreateParams;
            cp.Style = unchecked((int)(WS_POPUP | WS_CLIPSIBLINGS));
            cp.ExStyle |= (int)(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
            return cp;
        }
    }

    protected override bool ShowWithoutActivation => true;

    protected override void OnHandleCreated(EventArgs e)
    {
        base.OnHandleCreated(e);
        if (_isPrimary)
        {
            Guid guid = GUID_CONSOLE_DISPLAY_STATE;
            _powerNotifyHandle = RegisterPowerSettingNotification(Handle, ref guid, 0);
        }
        _healthTimer.Start();
    }

    protected override void OnHandleDestroyed(EventArgs e)
    {
        _healthTimer.Stop();
        if (_powerNotifyHandle != IntPtr.Zero)
        {
            UnregisterPowerSettingNotification(_powerNotifyHandle);
            _powerNotifyHandle = IntPtr.Zero;
        }
        base.OnHandleDestroyed(e);
    }

    protected override void WndProc(ref WinForms.Message m)
    {
        if (_taskbarCreatedMsg != 0 && m.Msg == (int)_taskbarCreatedMsg)
        {
            if (_isPrimary)
            {
                _targetTaskbarHwnd = FindWindowW("Shell_TrayWnd", null);
                _cachedTrayNotifyHwnd = IntPtr.Zero;
                _isEmbedded = false;
                _embedRejectedFallback = false;
                _lastAppliedParent = IntPtr.Zero;
                _uiaProbeCompleted = false;
                _lastUiaProbeTicks = 0;
                _forceRedraw = true;
                EnsureAttachedAndPositioned();
                RenderFrame();
                ExplorerRestarted?.Invoke();
            }
        }
        else if (m.Msg == WM_SETTINGCHANGE || m.Msg == WM_DPICHANGED || m.Msg == WM_DISPLAYCHANGE)
        {
            _themeDetector.RefreshFromRegistry();
            _lastUiaProbeTicks = 0;
            _forceRedraw = true;
            EnsureAttachedAndPositioned();
            RenderFrame();
        }
        else if (m.Msg == WM_POWERBROADCAST && _isPrimary)
        {
            int wParam = m.WParam.ToInt32();
            if (wParam == PBT_APMSUSPEND)
            {
                DisplayPowerStateChanged?.Invoke(true);
            }
            else if (wParam == PBT_APMRESUMEAUTOMATIC)
            {
                DisplayPowerStateChanged?.Invoke(false);
            }
            else if (wParam == PBT_POWERSETTINGCHANGE && m.LParam != IntPtr.Zero)
            {
                try
                {
                    var setting = Marshal.PtrToStructure<POWERBROADCAST_SETTING>(m.LParam);
                    if (setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE)
                    {
                        // 0 = Monitor Off, 1 = On, 2 = Dimmed
                        DisplayPowerStateChanged?.Invoke(setting.Data == 0);
                    }
                }
                catch { }
            }
        }

        base.WndProc(ref m);
    }

    public void UpdateConfig(PerformanceMonitorConfig config)
    {
        _config = config.Clone();
        _config.Normalize();
        _orderedMetrics = _config.GetOrderedEnabledMetrics();
        _embedRejectedFallback = false;
        ApplyLocalizedMenuText();
        _forceRedraw = true;

        if (IsHandleCreated)
        {
            EnsureAttachedAndPositioned();
            RenderFrame();
        }
    }

    public void UpdateSnapshot(PerformanceSnapshot snapshot)
    {
        _latestSnapshot = snapshot;
        if (!IsHandleCreated || !Visible) return;
        RenderFrame();
    }

    public void UpdateSecondaryTaskbarHandle(IntPtr newHwnd)
    {
        _targetTaskbarHwnd = newHwnd;
        _isEmbedded = false;
        _forceRedraw = true;
        if (IsHandleCreated)
        {
            EnsureAttachedAndPositioned();
            RenderFrame();
        }
    }

    private void OnLanguageChanged(string _)
    {
        if (IsHandleCreated && InvokeRequired)
        {
            BeginInvoke(ApplyLocalizedMenuText);
            return;
        }
        ApplyLocalizedMenuText();
    }

    private void OnThemeChanged()
    {
        _forceRedraw = true;
        if (IsHandleCreated)
        {
            if (InvokeRequired) BeginInvoke(RenderFrame);
            else RenderFrame();
        }
    }

    private void ApplyLocalizedMenuText()
    {
        _menuDetail.Text = LocalizationManager.Get("PerfMenuOpenDetail");
        _menuModeCompact.Text = LocalizationManager.Get("PerfModeCompact");
        _menuModeStandard.Text = LocalizationManager.Get("PerfModeStandard");
        _menuModeGraph.Text = LocalizationManager.Get("PerfModeGraph");
        _menuPlaceEmbedded.Text = LocalizationManager.Get("PerfPlaceEmbedded");
        _menuPlaceFloating.Text = LocalizationManager.Get("PerfPlaceFloating");
        _menuPlaceTrayOnly.Text = LocalizationManager.Get("PerfPlaceTrayOnly");
        _menuResetPos.Text = LocalizationManager.Get("PerfMenuResetPos");
        _menuTaskMgr.Text = LocalizationManager.Get("PerfMenuTaskMgr");
        _menuSettings.Text = LocalizationManager.Get("PerfMenuSettings");
        _menuOpenMain.Text = LocalizationManager.Get("TrayOpen");

        _menuModeCompact.Checked = _config.DisplayMode == TaskbarDisplayMode.Compact;
        _menuModeStandard.Checked = _config.DisplayMode == TaskbarDisplayMode.Standard;
        _menuModeGraph.Checked = _config.DisplayMode == TaskbarDisplayMode.Graph;

        _menuPlaceEmbedded.Checked = _config.PlacementMode == TaskbarPlacementMode.TaskbarEmbedded;
        _menuPlaceFloating.Checked = _config.PlacementMode == TaskbarPlacementMode.FloatingDocked;
        _menuPlaceTrayOnly.Checked = _config.PlacementMode == TaskbarPlacementMode.TrayOnly;
        _menuResetPos.Visible = _config.PlacementMode == TaskbarPlacementMode.FloatingDocked;
    }

    /// <summary>
    /// Attaches to Shell_TrayWnd (or Shell_SecondaryTrayWnd) in TaskbarEmbedded mode,
    /// or positions as a topmost docked layered strip in FloatingDocked mode (also used as automatic fallback).
    /// </summary>
    public void EnsureAttachedAndPositioned()
    {
        if (!IsHandleCreated || IsDisposed) return;

        if (_isPrimary && (_targetTaskbarHwnd == IntPtr.Zero || !IsWindow(_targetTaskbarHwnd)))
        {
            _targetTaskbarHwnd = FindWindowW("Shell_TrayWnd", null);
            _isEmbedded = false;
        }

        bool hasValidTaskbar = _targetTaskbarHwnd != IntPtr.Zero && IsWindow(_targetTaskbarHwnd);
        RECT trayRect = default;
        if (hasValidTaskbar)
        {
            GetWindowRect(_targetTaskbarHwnd, out trayRect);
        }
        else
        {
            var screen = WinForms.Screen.PrimaryScreen?.Bounds ?? new Rectangle(0, 0, 1920, 1080);
            trayRect = new RECT { Left = screen.Left, Top = screen.Bottom - 48, Right = screen.Right, Bottom = screen.Bottom };
        }

        uint dpi = GetDpiSafe(hasValidTaskbar ? _targetTaskbarHwnd : Handle);
        float scale = dpi / 96f;

        int taskbarHeight = Math.Max((int)(36 * scale), trayRect.Height);
        int desiredHeight = Math.Clamp(taskbarHeight - (int)(6 * scale), (int)(26 * scale), Math.Max((int)(28 * scale), taskbarHeight - 2));
        int desiredWidth = CalculateDesiredWidth(scale);

        bool wantEmbedded = _config.PlacementMode == TaskbarPlacementMode.TaskbarEmbedded &&
                            hasValidTaskbar &&
                            !_embedRejectedFallback;

        if (wantEmbedded)
        {
            if (!_isEmbedded || GetParent(Handle) != _targetTaskbarHwnd)
            {
                if (TryEmbedIntoTaskbar(_targetTaskbarHwnd))
                {
                    _isEmbedded = true;
                }
                else
                {
                    // Automatic safe fallback to FloatingDocked if taskbar embedding is rejected
                    DetachToFloatingTopmost();
                    _isEmbedded = false;
                }
            }
        }
        else
        {
            if (_isEmbedded || GetParent(Handle) != IntPtr.Zero)
            {
                DetachToFloatingTopmost();
                _isEmbedded = false;
            }
        }

        // Compute target screen coordinates (anchored just left of TrayNotifyWnd)
        CalculateDockedScreenRect(trayRect, desiredWidth, desiredHeight, scale, out int screenX, out int screenY);

        if (!_isEmbedded && _isPrimary && _config.PlacementMode == TaskbarPlacementMode.FloatingDocked &&
            _config.FloatingX.HasValue && _config.FloatingY.HasValue)
        {
            // Keep user-dragged position clamped within virtual screen
            var vs = WinForms.SystemInformation.VirtualScreen;
            screenX = Math.Clamp(_config.FloatingX.Value, vs.Left, Math.Max(vs.Left, vs.Right - desiredWidth));
            screenY = Math.Clamp(_config.FloatingY.Value, vs.Top, Math.Max(vs.Top, vs.Bottom - desiredHeight));
        }

        int targetX = _isEmbedded ? (screenX - trayRect.Left) : screenX;
        int targetY = _isEmbedded ? (screenY - trayRect.Top) : screenY;
        IntPtr currentParent = _isEmbedded ? _targetTaskbarHwnd : IntPtr.Zero;

        bool geometryChanged =
            targetX != _lastAppliedX ||
            targetY != _lastAppliedY ||
            desiredWidth != _lastAppliedW ||
            desiredHeight != _lastAppliedH ||
            _isEmbedded != _lastAppliedEmbedded ||
            currentParent != _lastAppliedParent;

        if (geometryChanged)
        {
            SetWindowPos(
                Handle,
                _isEmbedded ? HWND_TOP : HWND_TOPMOST,
                targetX,
                targetY,
                desiredWidth,
                desiredHeight,
                SWP_NOACTIVATE | SWP_SHOWWINDOW);

            _lastAppliedX = targetX;
            _lastAppliedY = targetY;
            _lastAppliedW = desiredWidth;
            _lastAppliedH = desiredHeight;
            _lastAppliedEmbedded = _isEmbedded;
            _lastAppliedParent = currentParent;
        }

        if (_surfaceBitmap is null || _surfaceW != desiredWidth || _surfaceH != desiredHeight)
        {
            _forceRedraw = true;
        }
    }

    private bool TryEmbedIntoTaskbar(IntPtr taskbarHwnd)
    {
        try
        {
            long style = GetWindowLongPtr(Handle, GWL_STYLE).ToInt64();
            style &= ~((long)WS_POPUP);
            style |= (long)(WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS);
            SetWindowLongPtr(Handle, GWL_STYLE, new IntPtr(style));

            long exStyle = GetWindowLongPtr(Handle, GWL_EXSTYLE).ToInt64();
            exStyle &= ~((long)WS_EX_TOPMOST);
            exStyle |= (long)(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
            SetWindowLongPtr(Handle, GWL_EXSTYLE, new IntPtr(exStyle));

            SetParent(Handle, taskbarHwnd);
            return GetParent(Handle) == taskbarHwnd;
        }
        catch
        {
            return false;
        }
    }

    private void DetachToFloatingTopmost()
    {
        try
        {
            SetParent(Handle, IntPtr.Zero);

            long style = GetWindowLongPtr(Handle, GWL_STYLE).ToInt64();
            style &= ~((long)WS_CHILD);
            style |= (long)(WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS);
            SetWindowLongPtr(Handle, GWL_STYLE, new IntPtr(style));

            long exStyle = GetWindowLongPtr(Handle, GWL_EXSTYLE).ToInt64();
            exStyle |= (long)(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST);
            SetWindowLongPtr(Handle, GWL_EXSTYLE, new IntPtr(exStyle));
        }
        catch { }
    }

    private void CalculateDockedScreenRect(RECT trayRect, int width, int height, float scale, out int x, out int y)
    {
        int gap = (int)(10 * scale);
        int rightAnchor = trayRect.Right - gap;

        if (_isPrimary && _targetTaskbarHwnd != IntPtr.Zero)
        {
            if (_cachedTrayNotifyHwnd == IntPtr.Zero || !IsWindow(_cachedTrayNotifyHwnd))
            {
                _cachedTrayNotifyHwnd = FindWindowExW(_targetTaskbarHwnd, IntPtr.Zero, "TrayNotifyWnd", null);
            }
            if (_cachedTrayNotifyHwnd != IntPtr.Zero && GetWindowRect(_cachedTrayNotifyHwnd, out var notifyRect) && notifyRect.Width > 0)
            {
                rightAnchor = notifyRect.Left - gap;
            }

            // Refresh Windows 11 right-side WidgetsButton / Weather bounds asynchronously (cached every 60s)
            long nowTicks = Environment.TickCount64;
            if (nowTicks - _lastUiaProbeTicks >= 60_000 || !_uiaProbeCompleted)
            {
                TriggerRightObstacleProbeAsync(_targetTaskbarHwnd, trayRect);
            }

            if (_cachedRightObstacleLeftPx.HasValue)
            {
                int obstacleLeft = _cachedRightObstacleLeftPx.Value;
                if (obstacleLeft > trayRect.Left + (trayRect.Width / 2) && obstacleLeft < rightAnchor + gap)
                {
                    rightAnchor = Math.Min(rightAnchor, obstacleLeft - gap);
                }
            }
            else if (!_uiaProbeCompleted && IsLeftAlignedWithRightWidgetsEnabled())
            {
                // Immediate pre-UIA reservation so the widget never flashes over Weather on startup
                rightAnchor -= (int)(168 * scale);
            }
        }
        else if (!_isPrimary && _targetTaskbarHwnd != IntPtr.Zero)
        {
            // Secondary Windows 11 taskbar has a clock area on the right (~95dp)
            rightAnchor = trayRect.Right - (int)(100 * scale);
        }

        x = Math.Max(trayRect.Left + (int)(8 * scale), rightAnchor - width);
        y = trayRect.Top + Math.Max(0, (trayRect.Height - height) / 2);
    }

    private void TriggerRightObstacleProbeAsync(IntPtr taskbarHwnd, RECT trayRect)
    {
        if (Interlocked.Exchange(ref _uiaProbeInFlight, 1) != 0)
        {
            return;
        }
        _lastUiaProbeTicks = Environment.TickCount64;

        _ = Task.Run(() =>
        {
            try
            {
                int? obstacleLeft = ProbeRightSideTaskbarObstacleLeftPx(taskbarHwnd, trayRect);
                bool changed = obstacleLeft != _cachedRightObstacleLeftPx || !_uiaProbeCompleted;
                _cachedRightObstacleLeftPx = obstacleLeft;
                _uiaProbeCompleted = true;

                if (changed && !IsDisposed && IsHandleCreated)
                {
                    BeginInvoke(() =>
                    {
                        if (!IsDisposed && IsHandleCreated)
                        {
                            EnsureAttachedAndPositioned();
                            _forceRedraw = true;
                            RenderFrame();
                        }
                    });
                }
            }
            catch
            {
                _uiaProbeCompleted = true;
            }
            finally
            {
                Interlocked.Exchange(ref _uiaProbeInFlight, 0);
            }
        });
    }

    private static int? ProbeRightSideTaskbarObstacleLeftPx(IntPtr taskbarHwnd, RECT trayRect)
    {
        try
        {
            var root = AutomationElement.FromHandle(taskbarHwnd);
            if (root is null) return null;

            int halfX = trayRect.Left + (trayRect.Width / 2);
            int? minRightSideLeft = null;

            // Check Windows 11 Widgets/Weather button (sits left of TrayNotifyWnd when taskbar is left-aligned)
            var widgetsCond = new PropertyCondition(AutomationElement.AutomationIdProperty, "WidgetsButton");
            var widgetsEl = root.FindFirst(TreeScope.Descendants, widgetsCond);
            if (widgetsEl is not null)
            {
                var r = widgetsEl.Current.BoundingRectangle;
                if (!r.IsEmpty && r.Width > 4 && r.Left > halfX && r.Right <= trayRect.Right)
                {
                    minRightSideLeft = (int)Math.Floor(r.Left);
                }
            }

            // Also guard against Copilot button if docked on the right side
            var copilotCond = new PropertyCondition(AutomationElement.AutomationIdProperty, "CopilotButton");
            var copilotEl = root.FindFirst(TreeScope.Descendants, copilotCond);
            if (copilotEl is not null)
            {
                var r = copilotEl.Current.BoundingRectangle;
                if (!r.IsEmpty && r.Width > 4 && r.Left > halfX && r.Right <= trayRect.Right)
                {
                    int left = (int)Math.Floor(r.Left);
                    if (!minRightSideLeft.HasValue || left < minRightSideLeft.Value)
                    {
                        minRightSideLeft = left;
                    }
                }
            }

            return minRightSideLeft;
        }
        catch
        {
            return null;
        }
    }

    private static bool IsLeftAlignedWithRightWidgetsEnabled()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", writable: false);
            if (key is null) return false;

            // TaskbarAl: 0 = Left-aligned (Widgets sit on the right beside system tray), 1 = Center-aligned (Widgets sit on far left)
            int align = key.GetValue("TaskbarAl") is int al ? al : 1;
            if (align != 0) return false;

            // TaskbarDa: 0 = Widgets disabled, 1 or missing = Widgets enabled by default on Win11
            int widgetsEnabled = key.GetValue("TaskbarDa") is int da ? da : 1;
            return widgetsEnabled != 0;
        }
        catch
        {
            return false;
        }
    }

    private int CalculateDesiredWidth(float scale)
    {
        var metrics = _orderedMetrics;
        if (metrics.Count == 0)
        {
            return (int)(68 * scale);
        }

        int padX = (int)(10 * scale);
        int spacing = (int)(_config.ItemSpacing * scale);
        float fontRatio = (float)(_config.FontSize / 11.0);

        int total = padX * 2;
        for (int i = 0; i < metrics.Count; i++)
        {
            int itemW = _config.DisplayMode switch
            {
                TaskbarDisplayMode.Compact => metrics[i] is PerfMetricKind.Net or PerfMetricKind.Ssd
                    ? (int)(82 * scale * fontRatio)
                    : (int)(64 * scale * fontRatio),
                TaskbarDisplayMode.Standard => metrics[i] is PerfMetricKind.Net or PerfMetricKind.Ssd
                    ? (int)(84 * scale * fontRatio)
                    : (int)(68 * scale * fontRatio),
                TaskbarDisplayMode.Graph => (int)(92 * scale * fontRatio),
                _ => (int)(68 * scale * fontRatio)
            };
            total += itemW;
            if (i < metrics.Count - 1) total += spacing;
        }

        return Math.Clamp(total, (int)(64 * scale), (int)(920 * scale));
    }

    // ── Mouse Interaction ───────────────────────────────────────────────────────

    protected override void OnMouseEnter(EventArgs e)
    {
        base.OnMouseEnter(e);
        _isHovered = true;
        _forceRedraw = true;
        RenderFrame();
    }

    protected override void OnMouseLeave(EventArgs e)
    {
        base.OnMouseLeave(e);
        _isHovered = false;
        _forceRedraw = true;
        RenderFrame();
    }

    protected override void OnMouseDown(WinForms.MouseEventArgs e)
    {
        base.OnMouseDown(e);
        if (e.Button == WinForms.MouseButtons.Left && !_isEmbedded && _config.PlacementMode == TaskbarPlacementMode.FloatingDocked)
        {
            _isDragging = true;
            _dragStartScreen = WinForms.Cursor.Position;
            _dragStartWindow = Location;
        }
    }

    protected override void OnMouseMove(WinForms.MouseEventArgs e)
    {
        base.OnMouseMove(e);
        if (_isDragging && e.Button == WinForms.MouseButtons.Left)
        {
            var cur = WinForms.Cursor.Position;
            int dx = cur.X - _dragStartScreen.X;
            int dy = cur.Y - _dragStartScreen.Y;
            if (Math.Abs(dx) > 4 || Math.Abs(dy) > 4)
            {
                int nx = _dragStartWindow.X + dx;
                int ny = _dragStartWindow.Y + dy;
                _lastAppliedX = nx;
                _lastAppliedY = ny;
                SetWindowPos(Handle, HWND_TOPMOST, nx, ny, Width, Height, SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    protected override void OnMouseUp(WinForms.MouseEventArgs e)
    {
        base.OnMouseUp(e);
        if (e.Button == WinForms.MouseButtons.Left)
        {
            bool moved = false;
            if (_isDragging)
            {
                _isDragging = false;
                var cur = WinForms.Cursor.Position;
                if (Math.Abs(cur.X - _dragStartScreen.X) > 4 || Math.Abs(cur.Y - _dragStartScreen.Y) > 4)
                {
                    moved = true;
                    if (GetWindowRect(Handle, out var rect))
                    {
                        FloatingPositionChanged?.Invoke(rect.Left, rect.Top);
                    }
                }
            }

            if (!moved)
            {
                RaiseLeftClick();
            }
        }
        else if (e.Button == WinForms.MouseButtons.Right)
        {
            ApplyLocalizedMenuText();
            _contextMenu.Show(WinForms.Cursor.Position);
        }
    }

    private void RaiseLeftClick()
    {
        if (GetWindowRect(Handle, out var rect))
        {
            uint dpi = GetDpiSafe(Handle);
            LeftClicked?.Invoke(new Rectangle(rect.Left, rect.Top, rect.Width, rect.Height), dpi);
        }
    }

    // ── Per-Pixel Alpha Layered Rendering (GDI+) ────────────────────────────────

    public void RenderFrame()
    {
        if (!IsHandleCreated || IsDisposed || Width <= 0 || Height <= 0) return;

        var metrics = _orderedMetrics;
        var snap = _latestSnapshot;
        int metricCount = Math.Min(metrics.Count, _resolvedScratch.Length);

        // Resolve metric strings once per frame and build lightweight change signature
        string sig = ResolveAndBuildSignature(metrics, metricCount, snap);
        if (!_forceRedraw && _config.DisplayMode != TaskbarDisplayMode.Graph && sig == _lastRenderSignature)
        {
            return;
        }
        _lastRenderSignature = sig;
        _forceRedraw = false;

        int w = Width;
        int h = Height;

        EnsureDibSurface(w, h);
        if (_surfaceGraphics is null || _memDc == IntPtr.Zero) return;

        uint dpi = GetDpiSafe(_targetTaskbarHwnd != IntPtr.Zero ? _targetTaskbarHwnd : Handle);
        float scale = dpi / 96f;
        bool isLight = _themeDetector.ResolveIsLightTheme(_config.ThemeMode);

        var g = _surfaceGraphics;
        g.Clear(Color.Transparent);

        DrawBackgroundPill(g, w, h, scale, isLight);

        if (metricCount > 0)
        {
            DrawMetrics(g, metrics, metricCount, w, h, scale, isLight);
        }

        PushDibToLayeredWindow(w, h);
    }

    private void EnsureDibSurface(int w, int h)
    {
        if (_surfaceBitmap is not null && _surfaceGraphics is not null && _memDc != IntPtr.Zero && _surfaceW == w && _surfaceH == h)
        {
            return;
        }

        ReleaseDibSurface();

        var bmi = new BITMAPINFOHEADER
        {
            biSize = (uint)Marshal.SizeOf<BITMAPINFOHEADER>(),
            biWidth = w,
            biHeight = -h, // top-down DIB matching GDI+ Bitmap row order
            biPlanes = 1,
            biBitCount = 32,
            biCompression = 0 // BI_RGB
        };

        IntPtr screenDc = GetDC(IntPtr.Zero);
        try
        {
            _memDc = CreateCompatibleDC(screenDc);
            _dibHBitmap = CreateDIBSection(screenDc, ref bmi, 0, out _dibBits, IntPtr.Zero, 0);
            if (_memDc != IntPtr.Zero && _dibHBitmap != IntPtr.Zero)
            {
                _oldDibBitmap = SelectObject(_memDc, _dibHBitmap);
            }
        }
        finally
        {
            ReleaseDC(IntPtr.Zero, screenDc);
        }

        if (_dibHBitmap != IntPtr.Zero && _dibBits != IntPtr.Zero)
        {
            _surfaceBitmap = new Bitmap(w, h, w * 4, PixelFormat.Format32bppPArgb, _dibBits);
            _surfaceGraphics = Graphics.FromImage(_surfaceBitmap);
            _surfaceGraphics.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
            _surfaceW = w;
            _surfaceH = h;
        }
    }

    private void ReleaseDibSurface()
    {
        _surfaceGraphics?.Dispose();
        _surfaceGraphics = null;
        _surfaceBitmap?.Dispose();
        _surfaceBitmap = null;
        if (_memDc != IntPtr.Zero)
        {
            if (_oldDibBitmap != IntPtr.Zero)
            {
                SelectObject(_memDc, _oldDibBitmap);
                _oldDibBitmap = IntPtr.Zero;
            }
            DeleteDC(_memDc);
            _memDc = IntPtr.Zero;
        }
        if (_dibHBitmap != IntPtr.Zero)
        {
            DeleteObject(_dibHBitmap);
            _dibHBitmap = IntPtr.Zero;
        }
        _dibBits = IntPtr.Zero;
        _surfaceW = 0;
        _surfaceH = 0;
    }

    private SolidBrush GetBrush(Color color)
    {
        int key = color.ToArgb();
        if (!_brushCache.TryGetValue(key, out var brush))
        {
            if (_brushCache.Count > 32)
            {
                foreach (var b in _brushCache.Values) b.Dispose();
                _brushCache.Clear();
            }
            brush = new SolidBrush(color);
            _brushCache[key] = brush;
        }
        return brush;
    }

    private Pen GetPen(Color color, float width)
    {
        int widthKey = (int)Math.Round(width * 10f);
        long key = ((long)color.ToArgb() << 16) | (uint)(widthKey & 0xFFFF);
        if (!_penCache.TryGetValue(key, out var pen))
        {
            if (_penCache.Count > 32)
            {
                foreach (var p in _penCache.Values) p.Dispose();
                _penCache.Clear();
            }
            pen = new Pen(color, width) { LineJoin = LineJoin.Round };
            _penCache[key] = pen;
        }
        return pen;
    }

    private string ResolveAndBuildSignature(IReadOnlyList<PerfMetricKind> metrics, int count, PerformanceSnapshot? snap)
    {
        if (snap is null)
        {
            for (int i = 0; i < count; i++)
            {
                var (lbl, val, pct, hex) = ResolveMetricDisplay(metrics[i], null);
                _resolvedScratch[i] = new ResolvedMetric(lbl, val, pct, hex);
            }
            return "empty";
        }

        var sb = _sigBuilder;
        sb.Clear();
        sb.Append(_isHovered ? 'H' : 'N').Append((int)_config.DisplayMode).Append('|');
        for (int i = 0; i < count; i++)
        {
            var (lbl, val, pct, hex) = ResolveMetricDisplay(metrics[i], snap);
            _resolvedScratch[i] = new ResolvedMetric(lbl, val, pct, hex);
            sb.Append((int)metrics[i]).Append(':').Append(val).Append(':').Append((int)pct).Append(';');
        }
        return sb.ToString();
    }

    private void DrawBackgroundPill(Graphics g, int w, int h, float scale, bool isLight)
    {
        float radius = 6f * scale;
        var rect = new RectangleF(0.5f, 0.5f, w - 1f, h - 1f);

        // In FloatingDocked mode draw a subtle frosted Fluent card; in Embedded mode keep transparent except subtle hover pill
        Color fill;
        Color border;
        if (!_isEmbedded)
        {
            fill = isLight
                ? Color.FromArgb(_isHovered ? 235 : 215, 243, 246, 250)
                : Color.FromArgb(_isHovered ? 235 : 210, 28, 30, 36);
            border = isLight
                ? Color.FromArgb(75, 15, 23, 42)
                : Color.FromArgb(65, 255, 255, 255);
        }
        else if (_isHovered)
        {
            fill = isLight
                ? Color.FromArgb(24, 0, 0, 0)
                : Color.FromArgb(28, 255, 255, 255);
            border = isLight
                ? Color.FromArgb(28, 0, 0, 0)
                : Color.FromArgb(35, 255, 255, 255);
        }
        else
        {
            // Minimal almost-invisible hit-test alpha (alpha=1) so mouse hover & click work cleanly everywhere
            g.FillRectangle(GetBrush(Color.FromArgb(1, 0, 0, 0)), 0, 0, w, h);
            return;
        }

        g.SmoothingMode = SmoothingMode.AntiAlias;
        using var path = CreateRoundedRect(rect, radius);
        g.FillPath(GetBrush(fill), path);

        if (border.A > 0)
        {
            using var pen = new Pen(border, 1f);
            g.DrawPath(pen, path);
        }
        g.SmoothingMode = SmoothingMode.None;
    }

    private void DrawMetrics(
        Graphics g,
        IReadOnlyList<PerfMetricKind> metrics,
        int count,
        int w,
        int h,
        float scale,
        bool isLight)
    {
        float padX = 10f * scale;
        float spacing = _config.ItemSpacing * scale;
        float availW = Math.Max(10f, w - padX * 2 - spacing * Math.Max(0, count - 1));
        float slotW = availW / count;

        Color labelColor = isLight ? Color.FromArgb(205, 51, 65, 85) : Color.FromArgb(205, 203, 213, 225);
        Color trackColor = isLight ? Color.FromArgb(42, 15, 23, 42) : Color.FromArgb(52, 255, 255, 255);

        float baseFontPx = (float)(_config.FontSize * scale);
        float labelFontPx = Math.Max(8f, baseFontPx * 0.82f);
        float valueFontPx = Math.Max(9f, baseFontPx * 0.96f);

        EnsureCachedFonts(_config.FontFamily, labelFontPx, valueFontPx);
        var labelFont = _cachedLabelFont!;
        var valueFont = _cachedValueFont!;
        var labelBrush = GetBrush(labelColor);
        var trackBrush = GetBrush(trackColor);

        int sparkCount = 0;
        if (_config.DisplayMode == TaskbarDisplayMode.Graph)
        {
            sparkCount = _monitorService.History.CopyRecentSparkline(_sparkScratch);
        }

        for (int i = 0; i < count; i++)
        {
            var kind = metrics[i];
            float x = padX + i * (slotW + spacing);
            ref readonly var resolved = ref _resolvedScratch[i];
            Color accent = ParseHexColorCached(resolved.ColorHex, isLight);
            var accentBrush = GetBrush(accent);

            switch (_config.DisplayMode)
            {
                case TaskbarDisplayMode.Compact:
                    DrawCompactItem(g, resolved.Label, resolved.ValueText, x, slotW, h, labelFont, valueFont, labelBrush, accentBrush);
                    break;

                case TaskbarDisplayMode.Standard:
                    DrawStandardItem(g, resolved.Label, resolved.ValueText, resolved.BarPercent, x, slotW, h, scale, labelFont, valueFont, labelBrush, accentBrush, trackBrush);
                    break;

                case TaskbarDisplayMode.Graph:
                    DrawGraphItem(g, kind, resolved.Label, resolved.ValueText, x, slotW, h, scale, labelFont, valueFont, labelBrush, accentBrush, accent, sparkCount);
                    break;
            }
        }
    }

    private static void DrawCompactItem(
        Graphics g,
        string label,
        string valueText,
        float x,
        float slotW,
        int h,
        Font labelFont,
        Font valueFont,
        Brush labelBrush,
        Brush valueBrush)
    {
        var labelSize = g.MeasureString(label, labelFont);
        var valSize = g.MeasureString(valueText, valueFont);
        float totalW = labelSize.Width + valSize.Width - 4f;
        float startX = x + Math.Max(0, (slotW - totalW) * 0.5f);
        float labelY = (h - labelSize.Height) * 0.5f + 0.5f;
        float valY = (h - valSize.Height) * 0.5f;

        g.DrawString(label, labelFont, labelBrush, startX, labelY);
        g.DrawString(valueText, valueFont, valueBrush, startX + labelSize.Width - 3f, valY);
    }

    private static void DrawStandardItem(
        Graphics g,
        string label,
        string valueText,
        double barPercent,
        float x,
        float slotW,
        int h,
        float scale,
        Font labelFont,
        Font valueFont,
        Brush labelBrush,
        Brush valueBrush,
        Brush trackBrush)
    {
        float topY = Math.Max(2f * scale, (h - (20f * scale)) * 0.5f);
        g.DrawString(label, labelFont, labelBrush, x, topY);

        var valSize = g.MeasureString(valueText, valueFont);
        float valX = Math.Max(x + 18f * scale, x + slotW - valSize.Width + 2f);
        g.DrawString(valueText, valueFont, valueBrush, valX, topY - 1f);

        float barH = Math.Max(3f, 3.2f * scale);
        float barY = Math.Min(h - barH - 3f * scale, topY + 14.5f * scale);
        float trackW = Math.Max(8f, slotW - 2f);
        g.FillRectangle(trackBrush, x + 1f, barY, trackW, barH);

        float fillFrac = (float)Math.Clamp(barPercent / 100.0, 0.0, 1.0);
        if (fillFrac > 0.01f)
        {
            float fillW = Math.Max(barH, trackW * fillFrac);
            g.FillRectangle(valueBrush, x + 1f, barY, fillW, barH);
        }
    }

    private void DrawGraphItem(
        Graphics g,
        PerfMetricKind kind,
        string label,
        string valueText,
        float x,
        float slotW,
        int h,
        float scale,
        Font labelFont,
        Font valueFont,
        Brush labelBrush,
        Brush valueBrush,
        Color accent,
        int sparkCount)
    {
        float textColW = slotW * 0.52f;
        float topY = Math.Max(1.5f * scale, (h - 24f * scale) * 0.5f);
        g.DrawString(label, labelFont, labelBrush, x, topY);
        g.DrawString(valueText, valueFont, valueBrush, x, topY + 10.5f * scale);

        float gx = x + textColW + 2f * scale;
        float gw = Math.Max(14f * scale, slotW - textColW - 3f * scale);
        float gy = 4f * scale;
        float gh = Math.Max(12f * scale, h - 8f * scale);

        g.SmoothingMode = SmoothingMode.AntiAlias;
        // Subtle sparkline frame
        using var framePath = CreateRoundedRect(new RectangleF(gx, gy, gw, gh), 3f * scale);
        g.FillPath(GetBrush(Color.FromArgb(24, accent.R, accent.G, accent.B)), framePath);

        if (sparkCount < 2)
        {
            g.SmoothingMode = SmoothingMode.None;
            return;
        }

        int ptCount = Math.Min(sparkCount, _graphPtsScratch.Length);
        var pts = ptCount == _graphPtsScratch.Length ? _graphPtsScratch : new PointF[ptCount];
        float maxScale = kind switch
        {
            PerfMetricKind.Ssd => 200f,   // 200 MB/s scale
            PerfMetricKind.Net => 2048f,  // 2 MB/s scale
            PerfMetricKind.Def => 50f,    // 50% scale so Defender spikes pop clearly
            _ => 100f
        };

        for (int i = 0; i < ptCount; i++)
        {
            float v = ExtractSparkValue(_sparkScratch[i], kind);
            float norm = Math.Clamp(v / maxScale, 0f, 1f);
            float px = gx + 1.5f + ((gw - 3f) * i / (ptCount - 1));
            float py = gy + gh - 1.5f - (norm * (gh - 3f));
            pts[i] = new PointF(px, py);
        }

        // Translucent area under curve
        using var areaPath = new GraphicsPath();
        areaPath.AddLine(pts[0].X, gy + gh - 1f, pts[0].X, pts[0].Y);
        areaPath.AddLines(pts);
        areaPath.AddLine(pts[ptCount - 1].X, pts[ptCount - 1].Y, pts[ptCount - 1].X, gy + gh - 1f);
        areaPath.CloseFigure();

        g.FillPath(GetBrush(Color.FromArgb(58, accent.R, accent.G, accent.B)), areaPath);

        g.DrawLines(GetPen(accent, Math.Max(1.2f, 1.3f * scale)), pts);
        g.SmoothingMode = SmoothingMode.None;
    }

    private static float ExtractSparkValue(in PerfHistoryPoint p, PerfMetricKind kind) => kind switch
    {
        PerfMetricKind.Cpu => p.CpuPercent,
        PerfMetricKind.Ram => p.RamPercent,
        PerfMetricKind.Gpu => p.GpuPercent >= 0 ? p.GpuPercent : 0f,
        PerfMetricKind.Ssd => p.DiskReadMBps + p.DiskWriteMBps,
        PerfMetricKind.Net => p.NetDownKBps + p.NetUpKBps,
        PerfMetricKind.Def => p.DefenderCpuPercent,
        PerfMetricKind.Av => p.MinimalAdCpuPercent,
        _ => 0f
    };

    private (string Label, string ValueText, double BarPercent, string ColorHex) ResolveMetricDisplay(
        PerfMetricKind kind,
        PerformanceSnapshot? snap)
    {
        if (snap is null)
        {
            return (kind.ToString().ToUpperInvariant(), "--", 0, _config.ColorLow);
        }

        return kind switch
        {
            PerfMetricKind.Cpu => (
                "CPU",
                $"{snap.CpuPercent:0}%",
                snap.CpuPercent,
                MetricColorRules.GetGeneralColorHex(snap.CpuPercent, _config)),

            PerfMetricKind.Ram => (
                "RAM",
                $"{snap.RamPercent:0}%",
                snap.RamPercent,
                MetricColorRules.GetGeneralColorHex(snap.RamPercent, _config)),

            PerfMetricKind.Gpu => snap.GpuPercent.HasValue
                ? ("GPU", $"{snap.GpuPercent.Value:0}%", snap.GpuPercent.Value, MetricColorRules.GetGeneralColorHex(snap.GpuPercent.Value, _config))
                : ("GPU", "N/A", 0, _config.ColorLow),

            PerfMetricKind.Ssd => (
                "SSD",
                MetricColorRules.FormatCompactSpeed(snap.DiskReadBytesPerSec + snap.DiskWriteBytesPerSec),
                Math.Clamp((snap.DiskReadBytesPerSec + snap.DiskWriteBytesPerSec) / (250.0 * 1024 * 1024) * 100.0, 0, 100),
                MetricColorRules.GetGeneralColorHex(
                    Math.Clamp((snap.DiskReadBytesPerSec + snap.DiskWriteBytesPerSec) / (250.0 * 1024 * 1024) * 100.0, 0, 100),
                    _config)),

            PerfMetricKind.Net => (
                "NET",
                $"↓{MetricColorRules.FormatCompactSpeed(snap.NetDownloadBytesPerSec)}",
                Math.Clamp((snap.NetDownloadBytesPerSec + snap.NetUploadBytesPerSec) / (25.0 * 1024 * 1024) * 100.0, 0, 100),
                MetricColorRules.GetGeneralColorHex(
                    Math.Clamp((snap.NetDownloadBytesPerSec + snap.NetUploadBytesPerSec) / (25.0 * 1024 * 1024) * 100.0, 0, 100),
                    _config)),

            PerfMetricKind.Def => snap.DefenderProcessFound
                ? ("DEF",
                    snap.DefenderCpuPercent >= 10.0 ? $"{snap.DefenderCpuPercent:0}%" : $"{snap.DefenderCpuPercent:0.0}%",
                    Math.Clamp(snap.DefenderCpuPercent * 2.5, 0, 100),
                    MetricColorRules.GetDefenderColorHex(snap.DefenderCpuPercent, _config))
                : ("DEF", "N/A", 0, _config.ColorLow),

            PerfMetricKind.Av => (
                "AV",
                $"{snap.MinimalAdCpuPercent:0.0}%",
                Math.Clamp(snap.MinimalAdCpuPercent * 10.0, 0, 100),
                MetricColorRules.GetGeneralColorHex(snap.MinimalAdCpuPercent, _config)),

            _ => ("--", "N/A", 0, _config.ColorLow)
        };
    }

    private void EnsureCachedFonts(string family, float labelPx, float valuePx)
    {
        if (_cachedLabelFont is not null &&
            _cachedValueFont is not null &&
            string.Equals(_cachedFontFamily, family, StringComparison.Ordinal) &&
            Math.Abs(_cachedLabelFontPx - labelPx) < 0.05f &&
            Math.Abs(_cachedValueFontPx - valuePx) < 0.05f)
        {
            return;
        }
        _cachedLabelFont?.Dispose();
        _cachedValueFont?.Dispose();
        _cachedLabelFont = CreateSafeFont(family, labelPx, FontStyle.Regular);
        _cachedValueFont = CreateSafeFont(family, valuePx, FontStyle.Regular);
        _cachedFontFamily = family;
        _cachedLabelFontPx = labelPx;
        _cachedValueFontPx = valuePx;
    }

    private void PushDibToLayeredWindow(int w, int h)
    {
        if (_memDc == IntPtr.Zero) return;

        IntPtr screenDc = GetDC(IntPtr.Zero);
        try
        {
            var size = new SIZE(w, h);
            var srcPoint = new POINT(0, 0);
            POINT dstPoint = new(_lastAppliedX, _lastAppliedY);

            var blend = new BLENDFUNCTION
            {
                BlendOp = AC_SRC_OVER,
                BlendFlags = 0,
                SourceConstantAlpha = 255,
                AlphaFormat = AC_SRC_ALPHA
            };

            bool ok = UpdateLayeredWindow(Handle, screenDc, ref dstPoint, ref size, _memDc, ref srcPoint, 0, ref blend, ULW_ALPHA);
            if (!ok && _isEmbedded)
            {
                _embedRejectedFallback = true;
                DetachToFloatingTopmost();
                _isEmbedded = false;
                _lastAppliedEmbedded = false;
                EnsureAttachedAndPositioned();
                dstPoint = new POINT(_lastAppliedX, _lastAppliedY);
                UpdateLayeredWindow(Handle, screenDc, ref dstPoint, ref size, _memDc, ref srcPoint, 0, ref blend, ULW_ALPHA);
            }
        }
        finally
        {
            ReleaseDC(IntPtr.Zero, screenDc);
        }
    }

    private static GraphicsPath CreateRoundedRect(RectangleF rect, float radius)
    {
        var path = new GraphicsPath();
        float d = Math.Min(radius * 2f, Math.Min(rect.Width, rect.Height));
        if (d <= 0.5f)
        {
            path.AddRectangle(rect);
            return path;
        }
        path.AddArc(rect.X, rect.Y, d, d, 180, 90);
        path.AddArc(rect.Right - d, rect.Y, d, d, 270, 90);
        path.AddArc(rect.Right - d, rect.Bottom - d, d, d, 0, 90);
        path.AddArc(rect.X, rect.Bottom - d, d, d, 90, 90);
        path.CloseFigure();
        return path;
    }

    private static Font CreateSafeFont(string familyName, float pixelSize, FontStyle style)
    {
        try
        {
            return new Font(familyName, pixelSize, style, GraphicsUnit.Pixel);
        }
        catch
        {
            return new Font("Segoe UI", pixelSize, style, GraphicsUnit.Pixel);
        }
    }

    private Color ParseHexColorCached(string hex, bool isLightTaskbar)
    {
        var key = (hex, isLightTaskbar);
        if (_colorCache.TryGetValue(key, out var cached))
        {
            return cached;
        }
        if (_colorCache.Count > 64)
        {
            _colorCache.Clear();
        }
        var parsed = ParseHexColor(hex, isLightTaskbar);
        _colorCache[key] = parsed;
        return parsed;
    }

    private static Color ParseHexColor(string hex, bool isLightTaskbar)
    {
        try
        {
            var c = ColorTranslator.FromHtml(hex);
            // Slightly darken bright yellow/green on light taskbar for high WCAG contrast
            if (isLightTaskbar && c.GetBrightness() > 0.52f)
            {
                return Color.FromArgb(255, (int)(c.R * 0.78), (int)(c.G * 0.72), (int)(c.B * 0.72));
            }
            return c;
        }
        catch
        {
            return isLightTaskbar ? Color.FromArgb(15, 118, 110) : Color.FromArgb(16, 185, 129);
        }
    }

    private readonly struct ResolvedMetric(string label, string valueText, double barPercent, string colorHex)
    {
        public readonly string Label = label;
        public readonly string ValueText = valueText;
        public readonly double BarPercent = barPercent;
        public readonly string ColorHex = colorHex;
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            LocalizationManager.LanguageChanged -= OnLanguageChanged;
            _themeDetector.ThemeChanged -= OnThemeChanged;
            _healthTimer.Stop();
            _healthTimer.Dispose();
            ReleaseDibSurface();
            foreach (var b in _brushCache.Values) b.Dispose();
            _brushCache.Clear();
            foreach (var p in _penCache.Values) p.Dispose();
            _penCache.Clear();
            _cachedLabelFont?.Dispose();
            _cachedValueFont?.Dispose();
            _contextMenu.Dispose();
        }
        base.Dispose(disposing);
    }
}
