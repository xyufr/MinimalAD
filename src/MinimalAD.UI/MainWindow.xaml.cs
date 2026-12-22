using System.ComponentModel;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Optimization;
using MinimalAD.Core.Protection;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;
using WinForms = System.Windows.Forms;

namespace MinimalAD.UI;

public partial class MainWindow : Window
{
    private readonly MinimalAdClient _client;
    private readonly DispatcherTimer _refreshTimer;
    private MinimalAdConfig _currentConfig = MinimalAdConfig.CreateDefault();
    private ServiceTelemetrySnapshot? _lastTelemetry;
    private DefenderOptimizationState? _lastDefenderState;
    private bool _suppressLanguageEvent;

    public MainWindow(MinimalAdClient client, string? initialStatus = null)
    {
        InitializeComponent();
        _client = client;

        DevPolicyCombo.ItemsSource = Enum.GetValues<DevOptimizationPolicy>();
        EngineModeCombo.ItemsSource = Enum.GetValues<EngineBackendMode>();

        _suppressLanguageEvent = true;
        LanguageCombo.ItemsSource = LocalizationManager.SupportedLanguages;
        LanguageCombo.SelectedValue = LocalizationManager.CurrentLanguage;
        _suppressLanguageEvent = false;

        ApplyLocalizedColumnHeaders();

        if (!string.IsNullOrWhiteSpace(initialStatus))
        {
            FooterStatusText.Text = initialStatus;
        }

        LocalizationManager.LanguageChanged += OnLanguageChanged;

        _refreshTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(5)
        };
        _refreshTimer.Tick += async (_, _) =>
        {
            if (IsVisible)
            {
                await RefreshTelemetryAsync();
            }
        };

        Loaded += async (_, _) =>
        {
            await LoadAllAsync();
            _refreshTimer.Start();
        };
    }

    public bool AllowClose { get; set; }
    public event Action<ServiceTelemetrySnapshot>? TelemetryUpdated;

    protected override void OnClosing(CancelEventArgs e)
    {
        if (!AllowClose)
        {
            e.Cancel = true;
            Hide();
            return;
        }
        LocalizationManager.LanguageChanged -= OnLanguageChanged;
        _refreshTimer.Stop();
        base.OnClosing(e);
    }

    private void OnLanguageChanged(string lang)
    {
        ApplyLocalizedColumnHeaders();
        if (_lastTelemetry is not null)
        {
            ApplyTelemetryToUi(_lastTelemetry);
        }
        if (_lastDefenderState is not null)
        {
            ApplyDefenderStateToUi(_lastDefenderState);
        }
        FooterStatusText.Text = LocalizationManager.Get("FooterReady");
    }

    private void ApplyLocalizedColumnHeaders()
    {
        ColRecentVerdict.Header = LocalizationManager.Get("ColVerdict");
        ColRecentThreat.Header = LocalizationManager.Get("ColThreat");
        ColRecentEngine.Header = LocalizationManager.Get("ColEngine");
        ColRecentCache.Header = LocalizationManager.Get("ColCacheHit");
        ColRecentPath.Header = LocalizationManager.Get("ColFilePath");

        ColManualVerdict.Header = LocalizationManager.Get("ColVerdict");
        ColManualThreat.Header = LocalizationManager.Get("ColThreat");
        ColManualEngine.Header = LocalizationManager.Get("ColEngine");
        ColManualCache.Header = LocalizationManager.Get("ColCacheHit");
        ColManualDetail.Header = LocalizationManager.Get("ColDetail");
        ColManualPath.Header = LocalizationManager.Get("ColFilePath");

        ColQThreat.Header = LocalizationManager.Get("ColThreat");
        ColQSize.Header = LocalizationManager.Get("ColOrigSize");
        ColQTime.Header = LocalizationManager.Get("ColQuarantinedUtc");
        ColQPath.Header = LocalizationManager.Get("ColOrigPath");

        ColWscProvider.Header = LocalizationManager.Get("ColProviderName");
        ColWscState.Header = LocalizationManager.Get("ColStateHex");
        ColWscRt.Header = LocalizationManager.Get("ColRtOn");
        ColWscUpToDate.Header = LocalizationManager.Get("ColUpToDate");
        ColWscExe.Header = LocalizationManager.Get("ColSignedExe");

        ColBlkReq.Header = LocalizationManager.Get("ColRequirement");
        ColBlkMet.Header = LocalizationManager.Get("ColIsMet");
        ColBlkCur.Header = LocalizationManager.Get("ColCurrentStatus");
        ColBlkDetail.Header = LocalizationManager.Get("ColOfficialDetail");
    }

    private async void OnLanguageSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressLanguageEvent)
        {
            return;
        }

        if (LanguageCombo.SelectedValue is string langCode && !string.IsNullOrWhiteSpace(langCode))
        {
            LocalizationManager.ApplyLanguage(langCode);
            _currentConfig.Language = LocalizationManager.CurrentLanguage;
            try
            {
                await _client.SaveConfigAsync(_currentConfig);
            }
            catch { }
        }
    }

    private async Task LoadAllAsync()
    {
        await RefreshTelemetryAsync();
        await LoadConfigAsync();
        await RefreshDefenderOptimizationStatusAsync();
        await RefreshQuarantineAsync();
        await InspectWscAsync();
    }

    private async Task RefreshDefenderOptimizationStatusAsync()
    {
        var state = await Task.Run(DefenderOptimizer.QueryCurrentState);
        _lastDefenderState = state;
        ApplyDefenderStateToUi(state);
    }

    private void ApplyDefenderStateToUi(DefenderOptimizationState state)
    {
        if (!state.QuerySucceeded)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeAdminNeeded");
            DefenderOptBadge.Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(254, 243, 199));
            DefenderOptBadgeText.Foreground = new SolidColorBrush(System.Windows.Media.Color.FromRgb(146, 64, 14));
            DefenderOptStatusText.Text = LocalizationManager.Format("DefStatusReadError", state.ErrorMessage ?? "");
            return;
        }

        string scopeLabel = state.ThrottleForScheduledScanOnly
            ? LocalizationManager.Get("DefScopeScheduledOnly")
            : LocalizationManager.Get("DefScopeAllScans");
        string lowPrioLabel = state.EnableLowCpuPriority
            ? LocalizationManager.Get("StateOn")
            : LocalizationManager.Get("StateOff");

        DefenderOptStatusText.Text = LocalizationManager.Format(
            "DefStatusSummary",
            state.ScanAvgCpuLoadFactor,
            scopeLabel,
            lowPrioLabel,
            state.MatchedDevProcessCount,
            state.TotalRecommendedDevProcesses,
            state.ExcludedPaths.Count);

        if (state.IsCpuLimitOptimized && state.AreDevProcessesOptimized)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeFullOptimized");
            DefenderOptBadge.Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(209, 250, 229));
            DefenderOptBadgeText.Foreground = new SolidColorBrush(System.Windows.Media.Color.FromRgb(6, 95, 70));
        }
        else if (state.IsCpuLimitOptimized)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeCpuOnly");
            DefenderOptBadge.Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(224, 242, 254));
            DefenderOptBadgeText.Foreground = new SolidColorBrush(System.Windows.Media.Color.FromRgb(3, 105, 161));
        }
        else
        {
            DefenderOptBadgeText.Text = LocalizationManager.Format("DefBadgeCurrentPct", state.ScanAvgCpuLoadFactor);
            DefenderOptBadge.Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(254, 243, 199));
            DefenderOptBadgeText.Foreground = new SolidColorBrush(System.Windows.Media.Color.FromRgb(146, 64, 14));
        }
    }

    public async Task RunOneClickDefenderOptimizeAsync(bool includeDevExclusions)
    {
        SetDefenderButtonsEnabled(false);
        try
        {
            FooterStatusText.Text = includeDevExclusions
                ? LocalizationManager.Get("StatusApplyingDefFull")
                : LocalizationManager.Get("StatusApplyingDefCpuOnly");

            await _client.SaveConfigAsync(_currentConfig);

            var res = await DefenderOptimizer.ApplyOptimizationAsync(
                _currentConfig.TrustedDevDirectories,
                includeDevExclusions,
                targetCpuLoadPercent: 5);

            _lastDefenderState = res.UpdatedState;
            ApplyDefenderStateToUi(res.UpdatedState);

            string displayMsg = res.Success
                ? LocalizationManager.Get(includeDevExclusions ? "DefApplySuccessFull" : "DefApplySuccessCpuOnly")
                : res.Message;

            FooterStatusText.Text = displayMsg;

            if (res.Success)
            {
                System.Windows.MessageBox.Show(
                    displayMsg + "\n\n" + LocalizationManager.Get("MsgDefOptDoneExtra"),
                    LocalizationManager.Get("MsgDefOptDoneTitle"),
                    MessageBoxButton.OK,
                    MessageBoxImage.Information);
            }
            else
            {
                System.Windows.MessageBox.Show(
                    displayMsg,
                    LocalizationManager.Get("MsgDefOptWarnTitle"),
                    MessageBoxButton.OK,
                    MessageBoxImage.Warning);
            }
        }
        finally
        {
            SetDefenderButtonsEnabled(true);
        }
    }

    private void SetDefenderButtonsEnabled(bool enabled)
    {
        OneClickOptimizeDefenderBtn.IsEnabled = enabled;
        CpuOnlyLimitBtn.IsEnabled = enabled;
        RestoreDefenderBtn.IsEnabled = enabled;
    }

    private async void OnOneClickOptimizeDefenderClick(object sender, RoutedEventArgs e) =>
        await RunOneClickDefenderOptimizeAsync(includeDevExclusions: true);

    private async void OnCpuLimitOnlyClick(object sender, RoutedEventArgs e) =>
        await RunOneClickDefenderOptimizeAsync(includeDevExclusions: false);

    private async void OnRestoreDefenderClick(object sender, RoutedEventArgs e)
    {
        SetDefenderButtonsEnabled(false);
        try
        {
            FooterStatusText.Text = LocalizationManager.Get("StatusRestoringDef");
            var res = await DefenderOptimizer.RestoreDefaultsAsync(_currentConfig.TrustedDevDirectories);
            _lastDefenderState = res.UpdatedState;
            ApplyDefenderStateToUi(res.UpdatedState);
            FooterStatusText.Text = res.Success ? LocalizationManager.Get("DefRestoreSuccess") : res.Message;
        }
        finally
        {
            SetDefenderButtonsEnabled(true);
        }
    }

    private async Task RefreshTelemetryAsync()
    {
        try
        {
            var snap = await _client.GetTelemetryAsync();
            _lastTelemetry = snap;
            TelemetryUpdated?.Invoke(snap);
            ApplyTelemetryToUi(snap);
        }
        catch (Exception ex)
        {
            FooterStatusText.Text = LocalizationManager.Format("RefreshFailedFmt", ex.Message);
        }
    }

    private void ApplyTelemetryToUi(ServiceTelemetrySnapshot snap)
    {
        ServiceBadgeText.Text = snap.ServiceConnected
            ? LocalizationManager.Get("ServiceConnected")
            : LocalizationManager.Get("ServiceStandalone");

        RtStatusText.Text = snap.RealTimeProtectionRunning
            ? LocalizationManager.Get("KpiRunning")
            : LocalizationManager.Get("KpiPaused");

        CpuRamText.Text = $"CPU {snap.ServiceCpuPercent:0.00}% | {snap.ServiceWorkingSetMb:0.0} MB";
        PrivateMemText.Text = LocalizationManager.Format("KpiPrivateMemFmt", snap.ServicePrivateMemoryMb, snap.ActiveWatchedDirectories.Count);

        long totalLookups = snap.ScanCacheHits + snap.ScanCacheMisses;
        double hitRate = totalLookups > 0 ? (snap.ScanCacheHits * 100.0 / totalLookups) : 0;
        CacheStatsText.Text = LocalizationManager.Format("KpiCacheFmt", snap.ScanCacheCount, hitRate);
        DevSkipText.Text = LocalizationManager.Format("KpiDevSkipFmt", snap.TotalDevOptimizationSkipped);

        SigVersionText.Text = LocalizationManager.Format("KpiSigFmt", snap.DatabaseInfo.DatabaseVersion, snap.DatabaseInfo.TotalSignatures);
        EngineNameText.Text = snap.ActiveEngine;

        RecentEventsGrid.ItemsSource = snap.RecentEvents;
        LoadedSignaturesList.ItemsSource = snap.DatabaseInfo.LoadedFiles;
        SignatureStatusDetailText.Text = LocalizationManager.Format(
            "SigDetailFmt",
            snap.ActiveEngine,
            snap.ExternalClamAvAvailable ? LocalizationManager.Get("ClamDetected") : LocalizationManager.Get("ClamNotInstalled"),
            snap.DatabaseInfo.LoadedFileCount);
    }

    private async Task LoadConfigAsync()
    {
        _currentConfig = await _client.GetConfigAsync();
        DevPolicyCombo.SelectedItem = _currentConfig.DevPolicy;
        EngineModeCombo.SelectedItem = _currentConfig.EngineMode;
        ClamAvPathBox.Text = _currentConfig.ClamAvDirectory;

        string targetLang = LocalizationManager.NormalizeLanguage(_currentConfig.Language);
        if (!targetLang.Equals(LocalizationManager.CurrentLanguage, StringComparison.OrdinalIgnoreCase))
        {
            LocalizationManager.ApplyLanguage(targetLang);
        }
        _suppressLanguageEvent = true;
        LanguageCombo.SelectedValue = targetLang;
        _suppressLanguageEvent = false;

        BindDirectoryLists();
    }

    private void BindDirectoryLists()
    {
        TrustedDevDirsList.ItemsSource = null;
        TrustedDevDirsList.ItemsSource = _currentConfig.TrustedDevDirectories;
        MonitoredDirsList.ItemsSource = null;
        MonitoredDirsList.ItemsSource = _currentConfig.MonitoredDirectories;
    }

    private async Task RefreshQuarantineAsync()
    {
        QuarantineGrid.ItemsSource = await _client.ListQuarantineAsync();
    }

    private async Task InspectWscAsync()
    {
        var report = await _client.InspectWscAsync();
        WscSummaryText.Text = report.SummaryConclusion;
        WscHealthText.Text = report.WscAntivirusHealth;
        DefenderModeText.Text = report.DefenderStatus.QuerySucceeded
            ? $"{report.DefenderStatus.RunningMode} (RTP={(report.DefenderStatus.RealTimeProtectionEnabled ? "On" : "Off")})"
            : $"Restricted ({report.DefenderStatus.ErrorMessage})";
        PplStatusText.Text = report.CurrentProtectionLevel;
        WscProvidersGrid.ItemsSource = report.RegisteredProviders;
        WscBlockersGrid.ItemsSource = report.TechnicalBlockers;
    }

    public async Task ToggleRealTimeAsync()
    {
        await _client.ToggleRealTimeAsync();
        await RefreshTelemetryAsync();
        FooterStatusText.Text = LocalizationManager.Get("RealTimeToggled");
    }

    public async Task UpdateSignaturesAsync()
    {
        FooterStatusText.Text = LocalizationManager.Get("UpdatingSignatures");
        var res = await _client.UpdateSignaturesAsync();
        FooterStatusText.Text = $"[{res.SourceUsed}] {res.Message}";
        await RefreshTelemetryAsync();
    }

    public async Task RunQuickDownloadsScanAsync()
    {
        var downloads = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads");
        if (!Directory.Exists(downloads))
        {
            FooterStatusText.Text = LocalizationManager.Get("DownloadsNotFound");
            return;
        }
        await RunFolderScanAsync(downloads);
    }

    private async Task RunFolderScanAsync(string folder)
    {
        string scanningMsg = LocalizationManager.Format("ScanningFolderFmt", folder);
        FooterStatusText.Text = scanningMsg;
        ManualScanSummaryText.Text = scanningMsg;

        var summary = await _client.ScanDirectoryAsync(folder);
        ManualScanSummaryText.Text = LocalizationManager.Format(
            "FolderScanDoneFmt",
            summary.ElapsedMilliseconds,
            summary.TotalEvaluated,
            summary.CleanCount,
            summary.ThreatCount,
            summary.CacheHitCount,
            summary.SkippedCount);

        ManualScanGrid.ItemsSource = summary.Threats.Count > 0 ? summary.Threats : summary.SampleResults;
        FooterStatusText.Text = ManualScanSummaryText.Text;
        await RefreshTelemetryAsync();
        await RefreshQuarantineAsync();
    }

    private async void OnRefreshClick(object sender, RoutedEventArgs e) => await LoadAllAsync();
    private async void OnToggleRealTimeClick(object sender, RoutedEventArgs e) => await ToggleRealTimeAsync();
    private async void OnUpdateSignaturesClick(object sender, RoutedEventArgs e) => await UpdateSignaturesAsync();
    private async void OnQuickDownloadsClick(object sender, RoutedEventArgs e) => await RunQuickDownloadsScanAsync();
    private async void OnInspectWscClick(object sender, RoutedEventArgs e) => await InspectWscAsync();
    private async void OnRefreshQuarantineClick(object sender, RoutedEventArgs e) => await RefreshQuarantineAsync();

    private async void OnClearCacheClick(object sender, RoutedEventArgs e)
    {
        await _client.ClearScanCacheAsync();
        await RefreshTelemetryAsync();
        FooterStatusText.Text = LocalizationManager.Get("CacheCleared");
    }

    private async void OnScanFileClick(object sender, RoutedEventArgs e)
    {
        var dialog = new Microsoft.Win32.OpenFileDialog { Title = LocalizationManager.Get("DialogSelectFile") };
        if (dialog.ShowDialog() != true)
        {
            return;
        }

        FooterStatusText.Text = LocalizationManager.Format("ScanningFileFmt", dialog.FileName);
        var result = await _client.ScanFileAsync(dialog.FileName);
        ManualScanSummaryText.Text = LocalizationManager.Format(
            "FileScanDoneFmt",
            result.Verdict,
            result.ThreatName ?? "",
            result.Elapsed.TotalMilliseconds);
        ManualScanGrid.ItemsSource = new[] { result };
        FooterStatusText.Text = ManualScanSummaryText.Text;
        await RefreshTelemetryAsync();
        await RefreshQuarantineAsync();
    }

    private async void OnScanFolderClick(object sender, RoutedEventArgs e)
    {
        using var dialog = new WinForms.FolderBrowserDialog { Description = LocalizationManager.Get("DialogSelectFolder") };
        if (dialog.ShowDialog() != WinForms.DialogResult.OK || string.IsNullOrWhiteSpace(dialog.SelectedPath))
        {
            return;
        }
        await RunFolderScanAsync(dialog.SelectedPath);
    }

    private void OnAddDevDirClick(object sender, RoutedEventArgs e)
    {
        using var dialog = new WinForms.FolderBrowserDialog { Description = LocalizationManager.Get("DialogSelectDevDir") };
        if (dialog.ShowDialog() == WinForms.DialogResult.OK &&
            !_currentConfig.TrustedDevDirectories.Contains(dialog.SelectedPath, StringComparer.OrdinalIgnoreCase))
        {
            _currentConfig.TrustedDevDirectories.Add(dialog.SelectedPath);
            BindDirectoryLists();
        }
    }

    private void OnRemoveDevDirClick(object sender, RoutedEventArgs e)
    {
        if (TrustedDevDirsList.SelectedItem is string path)
        {
            _currentConfig.TrustedDevDirectories.Remove(path);
            BindDirectoryLists();
        }
    }

    private void OnAddMonitoredDirClick(object sender, RoutedEventArgs e)
    {
        using var dialog = new WinForms.FolderBrowserDialog { Description = LocalizationManager.Get("DialogSelectMonDir") };
        if (dialog.ShowDialog() == WinForms.DialogResult.OK &&
            !_currentConfig.MonitoredDirectories.Contains(dialog.SelectedPath, StringComparer.OrdinalIgnoreCase))
        {
            _currentConfig.MonitoredDirectories.Add(dialog.SelectedPath);
            BindDirectoryLists();
        }
    }

    private void OnRemoveMonitoredDirClick(object sender, RoutedEventArgs e)
    {
        if (MonitoredDirsList.SelectedItem is string path)
        {
            _currentConfig.MonitoredDirectories.Remove(path);
            BindDirectoryLists();
        }
    }

    private async void OnSaveConfigClick(object sender, RoutedEventArgs e)
    {
        if (DevPolicyCombo.SelectedItem is DevOptimizationPolicy policy)
        {
            _currentConfig.DevPolicy = policy;
        }
        if (EngineModeCombo.SelectedItem is EngineBackendMode mode)
        {
            _currentConfig.EngineMode = mode;
        }
        _currentConfig.ClamAvDirectory = ClamAvPathBox.Text.Trim();
        _currentConfig.Language = LocalizationManager.CurrentLanguage;

        await _client.SaveConfigAsync(_currentConfig);
        await RefreshTelemetryAsync();
        FooterStatusText.Text = LocalizationManager.Get("ConfigSaved");
    }

    private async void OnImportSignatureClick(object sender, RoutedEventArgs e)
    {
        var dialog = new Microsoft.Win32.OpenFileDialog
        {
            Title = LocalizationManager.Get("DialogImportSig"),
            Filter = LocalizationManager.Get("DialogImportSigFilter")
        };
        if (dialog.ShowDialog() != true)
        {
            return;
        }

        var res = await _client.ImportSignatureFileAsync(dialog.FileName);
        FooterStatusText.Text = res.Message;
        await RefreshTelemetryAsync();
    }

    private async void OnRestoreQuarantineClick(object sender, RoutedEventArgs e)
    {
        if (QuarantineGrid.SelectedItem is not QuarantineItem item)
        {
            return;
        }
        bool ok = await _client.RestoreQuarantineAsync(item.Id);
        FooterStatusText.Text = ok
            ? LocalizationManager.Format("QuarantineRestoredFmt", item.OriginalPath)
            : LocalizationManager.Get("QuarantineRestoreFailed");
        await RefreshQuarantineAsync();
        await RefreshTelemetryAsync();
    }

    private async void OnDeleteQuarantineClick(object sender, RoutedEventArgs e)
    {
        if (QuarantineGrid.SelectedItem is not QuarantineItem item)
        {
            return;
        }
        bool ok = await _client.DeleteQuarantineAsync(item.Id);
        FooterStatusText.Text = ok
            ? LocalizationManager.Get("QuarantineDeleted")
            : LocalizationManager.Get("QuarantineDeleteFailed");
        await RefreshQuarantineAsync();
        await RefreshTelemetryAsync();
    }
}
