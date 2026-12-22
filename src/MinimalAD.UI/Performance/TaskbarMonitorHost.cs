using System.Diagnostics;
using System.Windows.Threading;
using Microsoft.Win32;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;
using WinForms = System.Windows.Forms;

namespace MinimalAD.UI.Performance;

/// <summary>
/// Coordinates the primary &amp; multi-monitor secondary Windows 11 taskbar monitor strips,
/// the macOS Stats-style Detail Flyout Panel, system power/display-off pause handling,
/// and Defender high-CPU Windows notifications via MinimalAD's existing TrayIconManager.
/// </summary>
public sealed class TaskbarMonitorHost : IDisposable
{
    private readonly PerformanceMonitorService _monitorService;
    private readonly ThemeDetector _themeDetector;
    private readonly Dispatcher _uiDispatcher;
    private readonly TrayIconManager? _trayIcon;
    private readonly Action<PerformanceMonitorConfig> _onPersistConfig;
    private readonly Action _onOpenSettings;
    private readonly Action _onOpenMainWindow;

    private TaskbarMonitorWindow? _primaryWidget;
    private readonly List<TaskbarMonitorWindow> _secondaryWidgets = new();
    private PerformanceFlyoutWindow? _flyout;
    private PerformanceMonitorConfig _config;
    private bool _disposed;

    public TaskbarMonitorHost(
        PerformanceMonitorService monitorService,
        Dispatcher uiDispatcher,
        TrayIconManager? trayIcon,
        Action<PerformanceMonitorConfig> onPersistConfig,
        Action onOpenSettings,
        Action onOpenMainWindow)
    {
        _monitorService = monitorService;
        _uiDispatcher = uiDispatcher;
        _trayIcon = trayIcon;
        _onPersistConfig = onPersistConfig;
        _onOpenSettings = onOpenSettings;
        _onOpenMainWindow = onOpenMainWindow;
        _themeDetector = new ThemeDetector();
        _config = monitorService.GetConfigSnapshot();

        _monitorService.SnapshotUpdated += OnSnapshotUpdated;
        _monitorService.DefenderAlertRaised += OnDefenderAlertRaised;
        _monitorService.ConfigUpdated += OnConfigUpdated;

        SystemEvents.PowerModeChanged += OnPowerModeChanged;
        SystemEvents.DisplaySettingsChanged += OnDisplaySettingsChanged;

        ApplyConfigurationOnUiThread(_config);
    }

    public bool IsPrimaryEmbedded => _primaryWidget?.IsCurrentlyEmbedded ?? false;

    public void OpenDetailFlyout()
    {
        _uiDispatcher.BeginInvoke(() =>
        {
            if (_disposed) return;
            EnsureFlyoutCreated();
            if (_primaryWidget is not null && _primaryWidget.Visible &&
                TaskbarWin32.GetWindowRect(_primaryWidget.Handle, out var rect))
            {
                uint dpi = TaskbarWin32.GetDpiSafe(_primaryWidget.Handle);
                _flyout!.ToggleAtAnchor(new System.Drawing.Rectangle(rect.Left, rect.Top, rect.Width, rect.Height), dpi);
            }
            else
            {
                _flyout!.ShowDefaultBottomRight();
            }
        });
    }

    private void OnConfigUpdated(PerformanceMonitorConfig newConfig)
    {
        _uiDispatcher.BeginInvoke(() => ApplyConfigurationOnUiThread(newConfig));
    }

    private void ApplyConfigurationOnUiThread(PerformanceMonitorConfig cfg)
    {
        if (_disposed) return;
        _config = cfg.Clone();
        _config.Normalize();

        if (!_config.Enabled)
        {
            _monitorService.Stop();
            HideAllWidgets();
            _flyout?.HideFlyout();
            return;
        }

        if (!_monitorService.IsRunning)
        {
            _monitorService.Start();
        }

        if (_config.PlacementMode == TaskbarPlacementMode.TrayOnly)
        {
            HideAllWidgets();
            return;
        }

        EnsurePrimaryWidget();
        _primaryWidget!.UpdateConfig(_config);
        if (!_primaryWidget.Visible)
        {
            _primaryWidget.Show();
        }
        _primaryWidget.EnsureAttachedAndPositioned();
        _primaryWidget.RenderFrame();

        SyncSecondaryTaskbarWidgets();
    }

    private void EnsurePrimaryWidget()
    {
        if (_primaryWidget is not null && !_primaryWidget.IsDisposed) return;

        _primaryWidget = new TaskbarMonitorWindow(_monitorService, _themeDetector, isPrimary: true);
        WireWidgetEvents(_primaryWidget);
        _primaryWidget.DisplayPowerStateChanged += paused => _monitorService.SetPausedForPower(paused);
        _primaryWidget.ExplorerRestarted += () => _uiDispatcher.BeginInvoke(SyncSecondaryTaskbarWidgets);
    }

    private void SyncSecondaryTaskbarWidgets()
    {
        if (_disposed) return;

        bool wantSecondary = _config.Enabled &&
                             _config.ShowOnSecondaryTaskbars &&
                             _config.PlacementMode != TaskbarPlacementMode.TrayOnly;

        if (!wantSecondary)
        {
            DisposeSecondaryWidgets();
            return;
        }

        var handles = TaskbarWin32.FindSecondaryTaskbars();
        if (handles.Count == 0)
        {
            DisposeSecondaryWidgets();
            return;
        }

        // Remove stale secondary widgets
        for (int i = _secondaryWidgets.Count - 1; i >= 0; i--)
        {
            if (_secondaryWidgets[i].IsDisposed || !handles.Contains(_secondaryWidgets[i].TargetTaskbarHwnd))
            {
                _secondaryWidgets[i].Dispose();
                _secondaryWidgets.RemoveAt(i);
            }
        }

        // Add widgets for any new secondary taskbars
        foreach (var hwnd in handles)
        {
            var existing = _secondaryWidgets.FirstOrDefault(w => w.TargetTaskbarHwnd == hwnd);
            if (existing is null)
            {
                var widget = new TaskbarMonitorWindow(_monitorService, _themeDetector, isPrimary: false, secondaryTaskbarHwnd: hwnd);
                WireWidgetEvents(widget);
                widget.UpdateConfig(_config);
                widget.Show();
                widget.EnsureAttachedAndPositioned();
                widget.RenderFrame();
                _secondaryWidgets.Add(widget);
            }
            else
            {
                existing.UpdateConfig(_config);
                existing.EnsureAttachedAndPositioned();
                existing.RenderFrame();
            }
        }
    }

    private void WireWidgetEvents(TaskbarMonitorWindow widget)
    {
        widget.LeftClicked += (rect, dpi) =>
        {
            _uiDispatcher.BeginInvoke(() =>
            {
                if (_disposed) return;
                EnsureFlyoutCreated();
                _flyout!.ToggleAtAnchor(rect, dpi);
            });
        };

        widget.ModeChangeRequested += mode =>
        {
            var updated = _monitorService.GetConfigSnapshot();
            updated.DisplayMode = mode;
            _monitorService.UpdateConfig(updated);
            _onPersistConfig(updated);
        };

        widget.PlacementChangeRequested += placement =>
        {
            var updated = _monitorService.GetConfigSnapshot();
            updated.PlacementMode = placement;
            _monitorService.UpdateConfig(updated);
            _onPersistConfig(updated);
        };

        widget.ResetFloatingPositionRequested += () =>
        {
            var updated = _monitorService.GetConfigSnapshot();
            updated.FloatingX = null;
            updated.FloatingY = null;
            _monitorService.UpdateConfig(updated);
            _onPersistConfig(updated);
        };

        widget.FloatingPositionChanged += (x, y) =>
        {
            var updated = _monitorService.GetConfigSnapshot();
            updated.FloatingX = x;
            updated.FloatingY = y;
            _monitorService.UpdateConfig(updated);
            _onPersistConfig(updated);
        };

        widget.OpenTaskManagerRequested += () =>
        {
            try { Process.Start(new ProcessStartInfo("taskmgr.exe") { UseShellExecute = true }); } catch { }
        };

        widget.OpenSettingsRequested += () => _uiDispatcher.BeginInvoke(_onOpenSettings);
        widget.OpenMainWindowRequested += () => _uiDispatcher.BeginInvoke(_onOpenMainWindow);
    }

    private void EnsureFlyoutCreated()
    {
        if (_flyout is not null) return;
        _flyout = new PerformanceFlyoutWindow(_monitorService, _themeDetector);
        _flyout.OpenSettingsRequested += () => _uiDispatcher.BeginInvoke(_onOpenSettings);
    }

    private void OnSnapshotUpdated(PerformanceSnapshot snap)
    {
        if (_disposed) return;

        _uiDispatcher.BeginInvoke(DispatcherPriority.Background, () =>
        {
            if (_disposed) return;

            if (_primaryWidget is not null && !_primaryWidget.IsDisposed && _primaryWidget.Visible)
            {
                _primaryWidget.UpdateSnapshot(snap);
            }

            for (int i = 0; i < _secondaryWidgets.Count; i++)
            {
                var sw = _secondaryWidgets[i];
                if (!sw.IsDisposed && sw.Visible)
                {
                    sw.UpdateSnapshot(snap);
                }
            }

            if (_flyout is not null && _flyout.IsVisible)
            {
                _flyout.UpdateSnapshot(snap);
            }

            if (_config.PlacementMode == TaskbarPlacementMode.TrayOnly && _trayIcon is not null)
            {
                string summary = $"CPU {snap.CpuPercent:0}% | RAM {snap.RamPercent:0}% | DEF {snap.DefenderCpuPercent:0.0}%";
                _trayIcon.UpdatePerformanceTooltip(summary);
            }
            else
            {
                _trayIcon?.UpdatePerformanceTooltip(null);
            }
        });
    }

    private void OnDefenderAlertRaised(DefenderSpikeIncident incident)
    {
        _uiDispatcher.BeginInvoke(() =>
        {
            if (_disposed || _trayIcon is null) return;

            string title = LocalizationManager.Get("PerfDefAlertTitle");
            string devSuffix = incident.CorrelatedDevProcesses.Count > 0
                ? " " + LocalizationManager.Format("PerfDefAlertDevFmt", string.Join(", ", incident.CorrelatedDevProcesses.Take(3)))
                : string.Empty;

            string body = LocalizationManager.Format(
                "PerfDefAlertBodyFmt",
                incident.PeakCpuPercent,
                incident.DurationSeconds) + devSuffix;

            _trayIcon.ShowBalloon(title, body, WinForms.ToolTipIcon.Warning);
        });
    }

    private void OnPowerModeChanged(object? sender, PowerModeChangedEventArgs e)
    {
        if (e.Mode == PowerModes.Suspend)
        {
            _monitorService.SetPausedForPower(true);
        }
        else if (e.Mode == PowerModes.Resume)
        {
            _monitorService.SetPausedForPower(false);
        }
    }

    private void OnDisplaySettingsChanged(object? sender, EventArgs e)
    {
        _uiDispatcher.BeginInvoke(() =>
        {
            if (_disposed) return;
            _primaryWidget?.EnsureAttachedAndPositioned();
            _primaryWidget?.RenderFrame();
            SyncSecondaryTaskbarWidgets();
        });
    }

    private void HideAllWidgets()
    {
        if (_primaryWidget is not null && !_primaryWidget.IsDisposed)
        {
            _primaryWidget.Hide();
        }
        DisposeSecondaryWidgets();
    }

    private void DisposeSecondaryWidgets()
    {
        for (int i = 0; i < _secondaryWidgets.Count; i++)
        {
            try { _secondaryWidgets[i].Dispose(); } catch { }
        }
        _secondaryWidgets.Clear();
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;

        _monitorService.SnapshotUpdated -= OnSnapshotUpdated;
        _monitorService.DefenderAlertRaised -= OnDefenderAlertRaised;
        _monitorService.ConfigUpdated -= OnConfigUpdated;
        SystemEvents.PowerModeChanged -= OnPowerModeChanged;
        SystemEvents.DisplaySettingsChanged -= OnDisplaySettingsChanged;

        try { _flyout?.Close(); } catch { }
        try { _primaryWidget?.Dispose(); } catch { }
        DisposeSecondaryWidgets();
        _themeDetector.Dispose();
    }
}
