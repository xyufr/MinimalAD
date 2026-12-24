using System.Threading;
using System.Windows;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Performance;
using MinimalAD.UI.Recording;
using MinimalAD.UI.Screenshot;
using MinimalAD.UI.Services;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI;

public partial class App : System.Windows.Application
{
    private Mutex? _singleInstanceMutex;
    private MinimalAdClient? _client;
    private TrayIconManager? _trayIcon;
    private MainWindow? _mainWindow;
    private PerformanceMonitorService? _perfService;
    private TaskbarMonitorHost? _taskbarHost;
    private ScreenshotManager? _screenshots;
    private RecordingManager? _recordings;

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);

        // Apply saved language (defaults to English "en-US")
        var initialConfig = new ConfigStore().Load();
        LocalizationManager.ApplyLanguage(initialConfig.Language);
        ThemeManager.ApplyTheme(ThemeManager.LoadSavedTheme());

        // Run before single-instance mutex so elevated helper (--install-service-only / --uninstall / --check-service)
        // never collides with the parent GUI instance.
        var bootstrap = FirstRunServiceBootstrapper.HandleStartup(e.Args);
        if (bootstrap.ShouldExitApplication)
        {
            if (e.Args.Any(a => a.Equals("--check-service", StringComparison.OrdinalIgnoreCase)))
            {
                try
                {
                    for (int i = 0; i < e.Args.Length - 1; i++)
                    {
                        if (e.Args[i].Equals("--status-file", StringComparison.OrdinalIgnoreCase))
                        {
                            System.IO.File.WriteAllText(e.Args[i + 1], bootstrap.StatusMessage);
                            break;
                        }
                    }
                }
                catch { }
            }
            Shutdown(bootstrap.ExitCode);
            return;
        }

        bool allowMultiple = e.Args.Any(a => a.Equals("--test-instance", StringComparison.OrdinalIgnoreCase));
        if (!allowMultiple)
        {
            _singleInstanceMutex = new Mutex(true, @"Global\MinimalAD.UI.SingleInstance", out bool createdNew);
            if (!createdNew)
            {
                System.Windows.MessageBox.Show(
                    LocalizationManager.Get("AlreadyRunningMsg"),
                    "MinimalAD",
                    MessageBoxButton.OK,
                    MessageBoxImage.Information);
                Shutdown();
                return;
            }
        }

        _client = new MinimalAdClient();
        _perfService = new PerformanceMonitorService(initialConfig.PerformanceMonitor);

        string? initialStatus = bootstrap.PerformedFirstRunInstall
            ? LocalizationManager.Get("FirstRunInstallBalloonBody")
            : null;
        _mainWindow = new MainWindow(_client, _perfService, () => _taskbarHost?.OpenDetailFlyout(),
            CaptureFromMainWindow, RecordFromMainWindow, ShowScreenshotSettings, initialStatus);

        _trayIcon = new TrayIconManager(
            onOpenWindow: ShowMainWindow,
            onOpenPerfDetail: () => _taskbarHost?.OpenDetailFlyout(),
            onScreenshot: CaptureFromTray,
            onRecord: RecordFromTray,
            onOptimizeDefender: () =>
            {
                ShowMainWindow();
                _ = _mainWindow.RunOneClickDefenderOptimizeAsync(includeDevExclusions: true);
            },
            onQuickScan: () =>
            {
                ShowMainWindow();
                _ = _mainWindow.RunQuickDownloadsScanAsync();
            },
            onToggleRealTime: () => _ = _mainWindow.ToggleRealTimeAsync(),
            onUpdateSignatures: () =>
            {
                ShowMainWindow();
                _ = _mainWindow.UpdateSignaturesAsync();
            },
            onExitApp: ExitApplication);

        _screenshots = new ScreenshotManager(onError: message => _trayIcon?.ShowBalloon("MinimalAD", message));

        _recordings = new RecordingManager(notify: message => _trayIcon?.ShowBalloon("MinimalAD", message),
            hotkeyPressed: () => ToggleRecording(TimeSpan.Zero, fromMainWindow: false));
        UpdateHotkeyTexts();
        var hotkeysInUse = new List<string>();
        if (!_screenshots.Hotkey.IsRegistered)
        {
            hotkeysInUse.Add(LocalizationManager.Format("ShotHotkeyInUseFmt", _screenshots.Hotkey.Value.DisplayText));
        }
        if (!_recordings.Hotkey.IsRegistered)
        {
            hotkeysInUse.Add(LocalizationManager.Format("RecordHotkeyInUseFmt", _recordings.Hotkey.Value.DisplayText));
        }
        if (hotkeysInUse.Count > 0)
        {
            // One notification, because a second one would replace the first.
            _trayIcon.ShowBalloon("MinimalAD", string.Join(Environment.NewLine, hotkeysInUse));
        }
        _recordings.RecordingChanged += recording =>
        {
            _trayIcon?.SetRecording(recording);
            _mainWindow.SetRecording(recording);
        };

        _taskbarHost = new TaskbarMonitorHost(
            monitorService: _perfService,
            uiDispatcher: Dispatcher,
            trayIcon: _trayIcon,
            onPersistConfig: perfCfg =>
            {
                _ = Task.Run(async () =>
                {
                    try
                    {
                        var cfg = await _client.GetConfigAsync();
                        cfg.PerformanceMonitor = perfCfg.Clone();
                        await _client.SaveConfigAsync(cfg);
                    }
                    catch
                    {
                        try
                        {
                            var store = new ConfigStore();
                            var cfg = store.Load();
                            cfg.PerformanceMonitor = perfCfg.Clone();
                            store.Save(cfg);
                        }
                        catch { }
                    }
                });
            },
            onOpenSettings: () =>
            {
                ShowMainWindow();
                _mainWindow.SelectPerformanceMonitorTab();
            },
            onOpenMainWindow: ShowMainWindow);

        _mainWindow.TelemetryUpdated += snap =>
        {
            _trayIcon?.UpdateState(snap.ServiceConnected, snap.RealTimeProtectionRunning);
        };

        if (bootstrap.PerformedFirstRunInstall)
        {
            _trayIcon.ShowBalloon(
                LocalizationManager.Get("FirstRunInstallBalloonTitle"),
                LocalizationManager.Get("FirstRunInstallBalloonBody"));
        }

        _mainWindow.UpdateStarted += ExitApplication;
        StartUpdateChecks();

        bool startMinimized = e.Args.Any(a => a.Equals("--minimized", StringComparison.OrdinalIgnoreCase));
        if (!startMinimized)
        {
            ShowMainWindow();
        }
        if (e.Args.Any(a => a.Equals("--show-performance", StringComparison.OrdinalIgnoreCase)))
        {
            _taskbarHost.OpenDetailFlyout();
        }
    }

    /// <summary>Looks for a new version shortly after startup, then once a day.</summary>
    private void StartUpdateChecks()
    {
        var timer = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(15) };
        timer.Tick += async (_, _) =>
        {
            timer.Interval = TimeSpan.FromDays(1);
            if (_mainWindow is not null && await _mainWindow.CheckForUpdateInBackgroundAsync() is { } version)
            {
                _trayIcon?.ShowBalloon("MinimalAD", LocalizationManager.Format("UpdateBalloonFmt", version));
            }
        };
        timer.Start();
    }

    private void ShowMainWindow()
    {
        if (_mainWindow is null)
        {
            return;
        }

        if (!_mainWindow.IsVisible)
        {
            _mainWindow.Show();
        }
        if (_mainWindow.WindowState == WindowState.Minimized)
        {
            _mainWindow.WindowState = WindowState.Normal;
        }
        _mainWindow.Activate();
    }

    private void ShowScreenshotSettings()
    {
        if (_screenshots is not null && _recordings is not null && _mainWindow is not null)
        {
            new ScreenshotSettingsWindow(_screenshots.Hotkey, _recordings.Hotkey) { Owner = _mainWindow }.ShowDialog();
            UpdateHotkeyTexts();
        }
    }

    private void UpdateHotkeyTexts() => _trayIcon?.SetHotkeys(_screenshots?.Hotkey.DisplayText, _recordings?.Hotkey.DisplayText);

    // The menu fades out; without the delay it would still be in the picture.
    private void CaptureFromTray() => _ = _screenshots?.CaptureAsync(TimeSpan.FromMilliseconds(250));

    /// <summary>Hides the main window while capturing, because the user wants what is behind it.</summary>
    private async void CaptureFromMainWindow()
    {
        if (_screenshots is null || _mainWindow is null)
        {
            return;
        }
        _mainWindow.Hide();
        await _screenshots.CaptureAsync(TimeSpan.FromMilliseconds(250));
        if (!_mainWindow.AllowClose)
        {
            ShowMainWindow();
        }
    }

    private void RecordFromTray() => ToggleRecording(TimeSpan.FromMilliseconds(250), fromMainWindow: false);

    private void RecordFromMainWindow() => ToggleRecording(TimeSpan.FromMilliseconds(250), fromMainWindow: true);

    /// <summary>Takes the next step: choose the area, start, or stop. At the end it shows the finished video in its folder.</summary>
    private async void ToggleRecording(TimeSpan delay, bool fromMainWindow)
    {
        if (_recordings is null || _mainWindow is null)
        {
            return;
        }
        if (_recordings.StartOrStop())
        {
            return;
        }
        if (fromMainWindow)
        {
            _mainWindow.Hide();
        }
        string? path = await _recordings.RecordAsync(delay);
        if (_mainWindow.AllowClose)
        {
            return; // The app is exiting.
        }
        if (fromMainWindow)
        {
            ShowMainWindow();
        }
        if (path is not null)
        {
            System.Diagnostics.Process.Start("explorer.exe", $"/select,\"{path}\"")?.Dispose();
        }
    }

    /// <summary>Windows is signing out or shutting down: without its end the video could not be played.</summary>
    protected override void OnSessionEnding(SessionEndingCancelEventArgs e)
    {
        _recordings?.Finish();
        base.OnSessionEnding(e);
    }

    private void ExitApplication()
    {
        if (_mainWindow is not null)
        {
            _mainWindow.AllowClose = true;
        }
        _recordings?.Dispose();
        _screenshots?.Dispose();
        _taskbarHost?.Dispose();
        _perfService?.Dispose();
        if (_mainWindow is not null)
        {
            _mainWindow.Close();
        }
        _trayIcon?.Dispose();
        _client?.Dispose();
        _singleInstanceMutex?.Dispose();
        Shutdown();
    }
}
