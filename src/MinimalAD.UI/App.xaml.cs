using System.Threading;
using System.Windows;
using MinimalAD.Core.Configuration;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;

namespace MinimalAD.UI;

public partial class App : System.Windows.Application
{
    private Mutex? _singleInstanceMutex;
    private MinimalAdClient? _client;
    private TrayIconManager? _trayIcon;
    private MainWindow? _mainWindow;

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);

        // Apply saved language (defaults to English "en-US")
        var initialConfig = new ConfigStore().Load();
        LocalizationManager.ApplyLanguage(initialConfig.Language);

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

        _client = new MinimalAdClient();
        string? initialStatus = bootstrap.PerformedFirstRunInstall
            ? LocalizationManager.Get("FirstRunInstallBalloonBody")
            : null;
        _mainWindow = new MainWindow(_client, initialStatus);

        _trayIcon = new TrayIconManager(
            onOpenWindow: ShowMainWindow,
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

        bool startMinimized = e.Args.Any(a => a.Equals("--minimized", StringComparison.OrdinalIgnoreCase));
        if (!startMinimized)
        {
            ShowMainWindow();
        }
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

    private void ExitApplication()
    {
        if (_mainWindow is not null)
        {
            _mainWindow.AllowClose = true;
            _mainWindow.Close();
        }
        _trayIcon?.Dispose();
        _client?.Dispose();
        _singleInstanceMutex?.Dispose();
        Shutdown();
    }
}
