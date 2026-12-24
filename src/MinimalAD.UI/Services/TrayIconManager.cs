using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using MinimalAD.UI.Localization;
using WinForms = System.Windows.Forms;

namespace MinimalAD.UI.Services;

/// <summary>
/// Manages the Windows System Tray icon (NotifyIcon) with zero external icon dependencies,
/// quick context menu actions, and live English/Chinese localization.
/// </summary>
public sealed class TrayIconManager : IDisposable
{
    private readonly WinForms.NotifyIcon _notifyIcon;
    private readonly Icon _activeIcon;
    private readonly Icon _pausedIcon;
    private readonly WinForms.ToolStripMenuItem _openItem;
    private readonly WinForms.ToolStripMenuItem _perfDetailItem;
    private readonly WinForms.ToolStripMenuItem _screenshotItem;
    private readonly WinForms.ToolStripMenuItem _recordItem;
    private readonly WinForms.ToolStripMenuItem _optimizeDefItem;
    private readonly WinForms.ToolStripMenuItem _quickScanItem;
    private readonly WinForms.ToolStripMenuItem _toggleRtMenuItem;
    private readonly WinForms.ToolStripMenuItem _updateSigItem;
    private readonly WinForms.ToolStripMenuItem _exitItem;

    private bool _lastServiceConnected;
    private bool _lastRealTimeRunning;
    private bool _recording;
    private string? _perfTooltipSummary;

    public TrayIconManager(
        Action onOpenWindow,
        Action onOpenPerfDetail,
        Action onScreenshot,
        Action onRecord,
        Action onOptimizeDefender,
        Action onQuickScan,
        Action onToggleRealTime,
        Action onUpdateSignatures,
        Action onExitApp)
    {
        _activeIcon = CreateShieldIcon(Color.FromArgb(16, 185, 129));
        _pausedIcon = CreateShieldIcon(Color.FromArgb(245, 158, 11));

        _openItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onOpenWindow());
        _perfDetailItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onOpenPerfDetail());
        _screenshotItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onScreenshot());
        _recordItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onRecord());
        _optimizeDefItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onOptimizeDefender());
        _quickScanItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onQuickScan());
        _toggleRtMenuItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onToggleRealTime());
        _updateSigItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onUpdateSignatures());
        _exitItem = new WinForms.ToolStripMenuItem(string.Empty, null, (_, _) => onExitApp());

        var menu = new WinForms.ContextMenuStrip();
        menu.Items.Add(_openItem);
        menu.Items.Add(_perfDetailItem);
        menu.Items.Add(_screenshotItem);
        menu.Items.Add(_recordItem);
        menu.Items.Add(_optimizeDefItem);
        menu.Items.Add(new WinForms.ToolStripSeparator());
        menu.Items.Add(_quickScanItem);
        menu.Items.Add(_toggleRtMenuItem);
        menu.Items.Add(_updateSigItem);
        menu.Items.Add(new WinForms.ToolStripSeparator());
        menu.Items.Add(_exitItem);

        _notifyIcon = new WinForms.NotifyIcon
        {
            Icon = _activeIcon,
            ContextMenuStrip = menu,
            Visible = true
        };

        _notifyIcon.DoubleClick += (_, _) => onOpenWindow();

        LocalizationManager.LanguageChanged += OnLanguageChanged;
        ApplyLocalizedText();
    }

    public void UpdateState(bool serviceConnected, bool realTimeRunning)
    {
        _lastServiceConnected = serviceConnected;
        _lastRealTimeRunning = realTimeRunning;
        _notifyIcon.Icon = realTimeRunning ? _activeIcon : _pausedIcon;
        ApplyLocalizedText();
    }

    public void UpdatePerformanceTooltip(string? summary)
    {
        if (string.Equals(_perfTooltipSummary, summary, StringComparison.Ordinal))
        {
            return;
        }
        _perfTooltipSummary = summary;
        ApplyTooltipText();
    }

    /// <summary>Shows the hotkeys next to the menu items, or nothing when they could not be registered.</summary>
    public void SetHotkeys(string? screenshot, string? recording)
    {
        _screenshotItem.ShortcutKeyDisplayString = screenshot;
        _recordItem.ShortcutKeyDisplayString = recording;
    }

    public void SetRecording(bool recording)
    {
        _recording = recording;
        ApplyLocalizedText();
    }

    private void OnLanguageChanged(string _)
    {
        ApplyLocalizedText();
    }

    private void ApplyLocalizedText()
    {
        _openItem.Text = LocalizationManager.Get("TrayOpen");
        _perfDetailItem.Text = LocalizationManager.Get("PerfMenuOpenDetail");
        _screenshotItem.Text = LocalizationManager.Get("TrayScreenshot");
        _recordItem.Text = LocalizationManager.Get(_recording ? "TrayStopRecord" : "TrayRecord");
        _optimizeDefItem.Text = LocalizationManager.Get("TrayOptimizeDefender");
        _quickScanItem.Text = LocalizationManager.Get("TrayQuickScan");
        _toggleRtMenuItem.Text = _lastRealTimeRunning
            ? LocalizationManager.Get("TrayPauseRt")
            : LocalizationManager.Get("TrayEnableRt");
        _updateSigItem.Text = LocalizationManager.Get("TrayUpdateSig");
        _exitItem.Text = LocalizationManager.Get("TrayExit");
        ApplyTooltipText();
    }

    private void ApplyTooltipText()
    {
        if (!string.IsNullOrWhiteSpace(_perfTooltipSummary))
        {
            string perfTip = $"MinimalAD | {_perfTooltipSummary}";
            _notifyIcon.Text = perfTip.Length > 63 ? perfTip[..63] : perfTip;
            return;
        }

        string status = _lastServiceConnected
            ? (_lastRealTimeRunning
                ? LocalizationManager.Get("TrayStatusRunning")
                : LocalizationManager.Get("TrayStatusPaused"))
            : LocalizationManager.Get("TrayStatusStandalone");

        string tooltip = LocalizationManager.Format("TrayTooltipFmt", status);
        _notifyIcon.Text = tooltip.Length > 63 ? tooltip[..63] : tooltip;
    }

    public void ShowBalloon(string title, string message, WinForms.ToolTipIcon icon = WinForms.ToolTipIcon.Info)
    {
        _notifyIcon.ShowBalloonTip(3500, title, message, icon);
    }

    private static Icon CreateShieldIcon(Color fillColor)
    {
        using var bmp = new Bitmap(32, 32);
        using var g = Graphics.FromImage(bmp);
        g.SmoothingMode = SmoothingMode.AntiAlias;
        g.Clear(Color.Transparent);

        var shieldPoints = new[]
        {
            new Point(16, 2),
            new Point(28, 7),
            new Point(26, 20),
            new Point(16, 30),
            new Point(6, 20),
            new Point(4, 7)
        };

        using var brush = new SolidBrush(fillColor);
        using var borderPen = new Pen(Color.FromArgb(24, 24, 27), 1.8f);
        g.FillPolygon(brush, shieldPoints);
        g.DrawPolygon(borderPen, shieldPoints);

        using var checkPen = new Pen(Color.White, 2.8f)
        {
            StartCap = LineCap.Round,
            EndCap = LineCap.Round,
            LineJoin = LineJoin.Round
        };
        g.DrawLines(checkPen, new[]
        {
            new Point(10, 16),
            new Point(14, 21),
            new Point(22, 11)
        });

        IntPtr hIcon = bmp.GetHicon();
        try
        {
            using var temp = Icon.FromHandle(hIcon);
            return (Icon)temp.Clone();
        }
        finally
        {
            DestroyIcon(hIcon);
        }
    }

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DestroyIcon(IntPtr hIcon);

    public void Dispose()
    {
        LocalizationManager.LanguageChanged -= OnLanguageChanged;
        _notifyIcon.Visible = false;
        _notifyIcon.Dispose();
        _activeIcon.Dispose();
        _pausedIcon.Dispose();
    }
}
