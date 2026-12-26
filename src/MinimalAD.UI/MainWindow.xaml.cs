using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Globalization;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Optimization;
using MinimalAD.Core.Performance;
using MinimalAD.Core.Protection;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;
using MinimalAD.UI.Themes;
using WinForms = System.Windows.Forms;

namespace MinimalAD.UI;

public partial class MainWindow : Window
{
    private readonly MinimalAdClient _client;
    private readonly PerformanceMonitorService _perfService;
    private readonly Action _openPerfDetailAction;
    private readonly Action _screenshotAction;
    private readonly Action _recordAction;
    private readonly Action _screenshotSettingsAction;
    private readonly DispatcherTimer _refreshTimer;
    private MinimalAdConfig _currentConfig = MinimalAdConfig.CreateDefault();
    private ServiceTelemetrySnapshot? _lastTelemetry;
    private DefenderOptimizationState? _lastDefenderState;
    private bool _suppressLanguageEvent;
    private bool _suppressThemeEvent;
    private readonly ObservableCollection<PerfMetricOptionVm> _perfMetricsItems = new();
    private System.Windows.Point _dragStartPoint;

    public MainWindow(
        MinimalAdClient client,
        PerformanceMonitorService perfService,
        Action openPerfDetailAction,
        Action screenshotAction,
        Action recordAction,
        Action screenshotSettingsAction,
        string? initialStatus = null)
    {
        InitializeComponent();
        InitializeUpdate();
        DiskUsageView.StatusChanged += text => FooterStatusText.Text = text;
        _client = client;
        _perfService = perfService;
        _openPerfDetailAction = openPerfDetailAction;
        _screenshotAction = screenshotAction;
        _recordAction = recordAction;
        _screenshotSettingsAction = screenshotSettingsAction;

        DevPolicyCombo.ItemsSource = Enum.GetValues<DevOptimizationPolicy>();
        EngineModeCombo.ItemsSource = Enum.GetValues<EngineBackendMode>();

        InitializePerformanceSettingsControls();
        InitializeOverview();

        _suppressLanguageEvent = true;
        LanguageCombo.ItemsSource = LocalizationManager.SupportedLanguages;
        LanguageCombo.SelectedValue = LocalizationManager.CurrentLanguage;
        _suppressLanguageEvent = false;

        BindThemeOptions();
        ApplyLocalizedColumnHeaders();

        if (!string.IsNullOrWhiteSpace(initialStatus))
        {
            FooterStatusText.Text = initialStatus;
        }

        LocalizationManager.LanguageChanged += OnLanguageChanged;
        ThemeManager.ThemeChanged += OnThemeChanged;
        SourceInitialized += (_, _) => ThemeManager.ApplyWindowChrome(this);
        MemorySaver.Attach(this);

        _refreshTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(5)
        };
        _refreshTimer.Tick += async (_, _) =>
        {
            if (IsVisible)
            {
                await RefreshTelemetryAsync();
                if (!_perfService.IsRunning)
                {
                    ShowOverviewPerformance();
                }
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

    public void SelectPerformanceMonitorTab()
    {
        MainTabControl.SelectedItem = PerfMonitorTab;
        RefreshDefenderSpikesGrid();
    }

    protected override void OnClosing(CancelEventArgs e)
    {
        if (!AllowClose)
        {
            e.Cancel = true;
            Hide();
            DiskUsageView.Release();
            return;
        }
        LocalizationManager.LanguageChanged -= OnLanguageChanged;
        ThemeManager.ThemeChanged -= OnThemeChanged;
        _refreshTimer.Stop();
        base.OnClosing(e);
    }

    private void BindThemeOptions()
    {
        _suppressThemeEvent = true;
        ThemeCombo.ItemsSource = ThemeManager.GetOptions();
        ThemeCombo.SelectedValue = ThemeManager.CurrentTheme;
        _suppressThemeEvent = false;
    }

    private void OnThemeSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_suppressThemeEvent && ThemeCombo.SelectedValue is AppTheme theme)
        {
            ThemeManager.ApplyTheme(theme);
            ThemeManager.SaveTheme(theme);
        }
    }

    private void OnThemeChanged(AppTheme theme) => ThemeManager.ApplyWindowChrome(this);

    private void SetDefenderBadgeStyle(string kind)
    {
        DefenderOptBadge.SetResourceReference(Border.BackgroundProperty, $"Badge{kind}Bg");
        DefenderOptBadgeText.SetResourceReference(TextBlock.ForegroundProperty, $"Badge{kind}Fg");
    }

    private void OnLanguageChanged(string lang)
    {
        BindThemeOptions();
        ApplyLocalizedColumnHeaders();
        if (_lastTelemetry is not null)
        {
            ApplyTelemetryToUi(_lastTelemetry);
        }
        if (_lastDefenderState is not null)
        {
            ApplyDefenderStateToUi(_lastDefenderState);
        }
        ShowStartupReport();
        if (_cleanupFound.Count > 0)
        {
            ShowCleanup();
        }
        DiskUsageView.ApplyLanguage();
        ShowOverviewPerformance();
        FitHeader();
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

        ColSpikeStart.Header = LocalizationManager.Get("PerfColSpikeStart");
        ColSpikeDur.Header = LocalizationManager.Get("PerfColSpikeDur");
        ColSpikePeak.Header = LocalizationManager.Get("PerfColSpikePeak");
        ColSpikeDev.Header = LocalizationManager.Get("PerfColSpikeDev");
        ColSpikeTop.Header = LocalizationManager.Get("PerfColSpikeTop");

        ApplyLocalizedStartupHeaders();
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

    private Task LoadAllAsync() => Task.WhenAll(
        RefreshTelemetryAsync(),
        LoadConfigAsync(),
        RefreshDefenderOptimizationStatusAsync(),
        RefreshQuarantineAsync(),
        InspectWscAsync());

    private async Task RefreshDefenderOptimizationStatusAsync()
    {
        var state = await _client.GetDefenderOptimizationStateAsync();
        // If we already have a verified elevated state from this session and local non-admin WMI redacted exclusions, keep the verified state
        if (state.ExclusionsRequireAdmin && _lastDefenderState is { QuerySucceeded: true, ExclusionsRequireAdmin: false })
        {
            state = _lastDefenderState with
            {
                ScanAvgCpuLoadFactor = state.ScanAvgCpuLoadFactor,
                ThrottleForScheduledScanOnly = state.ThrottleForScheduledScanOnly,
                DisableCpuThrottleOnIdleScans = state.DisableCpuThrottleOnIdleScans,
                EnableLowCpuPriority = state.EnableLowCpuPriority
            };
        }
        _lastDefenderState = state;
        ApplyDefenderStateToUi(state);
    }

    private void ApplyDefenderStateToUi(DefenderOptimizationState state)
    {
        if (!state.QuerySucceeded)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeAdminNeeded");
            SetDefenderBadgeStyle("Warn");
            DefenderOptStatusText.Text = LocalizationManager.Format("DefStatusReadError", state.ErrorMessage ?? "");
            return;
        }

        string scopeLabel = state.ThrottleForScheduledScanOnly
            ? LocalizationManager.Get("DefScopeScheduledOnly")
            : LocalizationManager.Get("DefScopeAllScans");
        string lowPrioLabel = state.EnableLowCpuPriority
            ? LocalizationManager.Get("StateOn")
            : LocalizationManager.Get("StateOff");

        if (state.ExclusionsRequireAdmin)
        {
            DefenderOptStatusText.Text = LocalizationManager.Format(
                "DefStatusSummaryAdminExcl",
                state.ScanAvgCpuLoadFactor,
                scopeLabel,
                lowPrioLabel);
        }
        else
        {
            DefenderOptStatusText.Text = LocalizationManager.Format(
                "DefStatusSummary",
                state.ScanAvgCpuLoadFactor,
                scopeLabel,
                lowPrioLabel,
                state.MatchedDevProcessCount,
                state.TotalRecommendedDevProcesses,
                state.ExcludedPaths.Count);
        }

        if (state.IsCpuLimitOptimized && state.AreDevProcessesOptimized)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeFullOptimized");
            SetDefenderBadgeStyle("Ok");
        }
        else if (state.IsCpuLimitOptimized && state.ExclusionsRequireAdmin)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeCpuAdminExcl");
            SetDefenderBadgeStyle("Info");
        }
        else if (state.IsCpuLimitOptimized)
        {
            DefenderOptBadgeText.Text = LocalizationManager.Get("DefBadgeCpuOnly");
            SetDefenderBadgeStyle("Info");
        }
        else
        {
            DefenderOptBadgeText.Text = LocalizationManager.Format("DefBadgeCurrentPct", state.ScanAvgCpuLoadFactor);
            SetDefenderBadgeStyle("Warn");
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

    private void OnOpenDefenderSettingsClick(object sender, RoutedEventArgs e)
    {
        try
        {
            using var launcher = System.Diagnostics.Process.Start(
                new System.Diagnostics.ProcessStartInfo("windowsdefender://threatsettings/") { UseShellExecute = true });
        }
        catch (Exception ex) when (ex is Win32Exception or InvalidOperationException)
        {
            System.Windows.MessageBox.Show(this, LocalizationManager.Get("DefenderSettingsUnavailable"),
                "MinimalAD", MessageBoxButton.OK, MessageBoxImage.Warning);
        }
    }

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

        string badge = snap.ServiceConnected ? "Ok" : "Info";
        ServiceBadge.SetResourceReference(Border.BackgroundProperty, $"Badge{badge}Bg");
        ServiceBadgeText.SetResourceReference(TextBlock.ForegroundProperty, $"Badge{badge}Fg");

        ToggleRtButton.Content = LocalizationManager.Format("OverviewRealTimeFmt",
            LocalizationManager.Get(snap.RealTimeProtectionRunning ? "KpiRunning" : "KpiPaused"));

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

        // Automatically migrate legacy LocalSystem "systemprofile" paths & discover real VS installs (e.g. E:\Program\VisualStudio\VS2022)
        if (DevEnvironmentDetector.RepairConfigPathsForInteractiveUser(_currentConfig))
        {
            try
            {
                await _client.SaveConfigAsync(_currentConfig);
            }
            catch { }
        }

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
        BindPerformanceConfigToUi(_currentConfig.PerformanceMonitor);
        RefreshDefenderSpikesGrid();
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

    private void OnHeaderSizeChanged(object sender, SizeChangedEventArgs e) => FitHeader();

    /// <summary>In a narrow window some labels give way to their icons, so that the page title keeps its space.</summary>
    private void FitHeader()
    {
        // The French labels are the longest.
        bool isFrench = LocalizationManager.CurrentLanguage == LocalizationManager.French;
        var captureLabels = Header.ActualWidth < (isFrench ? 1060 : 900) ? Visibility.Collapsed : Visibility.Visible;
        ScreenshotText.Visibility = captureLabels;
        RecordText.Visibility = captureLabels;
        ServiceBadgeText.Visibility = isFrench && Header.ActualWidth < 900 ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OnScreenshotClick(object sender, RoutedEventArgs e) => _screenshotAction();
    private void OnRecordClick(object sender, RoutedEventArgs e) => _recordAction();

    /// <summary>While recording, the button stops it.</summary>
    public void SetRecording(bool recording)
    {
        string key = recording ? "BtnStopRecord" : "BtnRecord";
        RecordText.SetResourceReference(TextBlock.TextProperty, key);
        RecordButton.SetResourceReference(System.Windows.Automation.AutomationProperties.NameProperty, key);
    }

    private void OnScreenshotSettingsClick(object sender, RoutedEventArgs e) => _screenshotSettingsAction();
    private async void OnRefreshClick(object sender, RoutedEventArgs e) =>
        await Task.WhenAll(LoadAllAsync(),
            StartupTab.IsSelected ? LoadStartupAsync() : CleanupTab.IsSelected ? ScanCleanupAsync(elevate: false) : Task.CompletedTask);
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

        await RunFileScanAsync(dialog.FileName);
    }

    private async Task<ScanResult> RunFileScanAsync(string file)
    {
        FooterStatusText.Text = LocalizationManager.Format("ScanningFileFmt", file);
        var result = await _client.ScanFileAsync(file);
        ManualScanSummaryText.Text = LocalizationManager.Format(
            "FileScanDoneFmt",
            result.Verdict,
            result.ThreatName ?? "",
            result.Elapsed.TotalMilliseconds);
        ManualScanGrid.ItemsSource = new[] { result };
        FooterStatusText.Text = ManualScanSummaryText.Text;
        await RefreshTelemetryAsync();
        await RefreshQuarantineAsync();
        return result;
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

    // ── Performance Monitor Settings Tab Logic ──────────────────────────────────

    private void InitializePerformanceSettingsControls()
    {
        PerfPlacementCombo.ItemsSource = Enum.GetValues<TaskbarPlacementMode>();
        PerfDisplayModeCombo.ItemsSource = Enum.GetValues<TaskbarDisplayMode>();
        PerfThemeCombo.ItemsSource = Enum.GetValues<PerfThemeMode>();
        PerfIntervalCombo.ItemsSource = new[] { 500, 1000, 2000, 5000 };
        PerfRetentionCombo.ItemsSource = new[] { 1, 6, 12, 24 };
        PerfFontCombo.ItemsSource = new[] { "Segoe UI", "Segoe UI Variable Text", "Consolas", "Cascadia Mono", "Arial" };
        PerfMetricsList.ItemsSource = _perfMetricsItems;

        _perfService.DefenderAlertRaised += _ => Dispatcher.BeginInvoke(RefreshDefenderSpikesGrid);
        _perfService.ConfigUpdated += cfg => Dispatcher.BeginInvoke(() => BindPerformanceConfigToUi(cfg));
    }

    private void BindPerformanceConfigToUi(PerformanceMonitorConfig? rawCfg)
    {
        var cfg = (rawCfg ?? PerformanceMonitorConfig.CreateDefault()).Clone();
        cfg.Normalize();

        PerfEnabledCheck.IsChecked = cfg.Enabled;
        PerfAutoStartCheck.IsChecked = PerformanceMonitorService.IsWindowsAutoStartEnabled() || cfg.AutoStartWithWindows;
        PerfMultiMonCheck.IsChecked = cfg.ShowOnSecondaryTaskbars;

        PerfPlacementCombo.SelectedItem = cfg.PlacementMode;
        PerfDisplayModeCombo.SelectedItem = cfg.DisplayMode;
        PerfThemeCombo.SelectedItem = cfg.ThemeMode;
        PerfIntervalCombo.SelectedItem = cfg.RefreshIntervalMs;
        PerfRetentionCombo.SelectedItem = cfg.HistoryRetentionHours;

        PerfFontCombo.Text = cfg.FontFamily;
        PerfFontSizeBox.Text = cfg.FontSize.ToString("0.#", CultureInfo.InvariantCulture);
        PerfSpacingBox.Text = cfg.ItemSpacing.ToString(CultureInfo.InvariantCulture);

        PerfColorLowBox.Text = cfg.ColorLow;
        PerfColorMedBox.Text = cfg.ColorMedium;
        PerfColorHighBox.Text = cfg.ColorHigh;
        PerfColorCritBox.Text = cfg.ColorCritical;
        UpdateColorSwatches();

        PerfDefAlertEnableCheck.IsChecked = cfg.DefenderAlertEnabled;
        PerfDefThresholdBox.Text = cfg.DefenderAlertCpuThreshold.ToString("0.#", CultureInfo.InvariantCulture);
        PerfDefDurationBox.Text = cfg.DefenderAlertDurationSeconds.ToString(CultureInfo.InvariantCulture);

        _perfMetricsItems.Clear();
        var enabledSet = cfg.EnabledMetrics.ToHashSet();
        foreach (var kind in cfg.MetricOrder)
        {
            _perfMetricsItems.Add(new PerfMetricOptionVm(
                kind,
                kind.ToString().ToUpperInvariant(),
                GetMetricDescription(kind),
                enabledSet.Contains(kind)));
        }
    }

    private static string GetMetricDescription(PerfMetricKind kind) => kind switch
    {
        PerfMetricKind.Cpu => "CPU Usage, Frequency & Temp",
        PerfMetricKind.Ram => "RAM Usage, Used / Total GB",
        PerfMetricKind.Gpu => "GPU Usage, VRAM & Temp",
        PerfMetricKind.Ssd => "SSD Read / Write Speed & Temp",
        PerfMetricKind.Net => "Network Download / Upload Speed",
        PerfMetricKind.Def => "Microsoft Defender (MsMpEng.exe)",
        PerfMetricKind.Av => "MinimalAD Self CPU & RAM",
        _ => kind.ToString()
    };

    private PerformanceMonitorConfig ReadPerformanceConfigFromUi()
    {
        var cfg = (_currentConfig.PerformanceMonitor ?? PerformanceMonitorConfig.CreateDefault()).Clone();
        cfg.Enabled = PerfEnabledCheck.IsChecked == true;
        cfg.AutoStartWithWindows = PerfAutoStartCheck.IsChecked == true;
        cfg.ShowOnSecondaryTaskbars = PerfMultiMonCheck.IsChecked == true;

        if (PerfPlacementCombo.SelectedItem is TaskbarPlacementMode pm) cfg.PlacementMode = pm;
        if (PerfDisplayModeCombo.SelectedItem is TaskbarDisplayMode dm) cfg.DisplayMode = dm;
        if (PerfThemeCombo.SelectedItem is PerfThemeMode tm) cfg.ThemeMode = tm;
        if (PerfIntervalCombo.SelectedItem is int intervalMs) cfg.RefreshIntervalMs = intervalMs;
        if (PerfRetentionCombo.SelectedItem is int retentionHrs) cfg.HistoryRetentionHours = retentionHrs;

        cfg.FontFamily = string.IsNullOrWhiteSpace(PerfFontCombo.Text) ? "Segoe UI" : PerfFontCombo.Text.Trim();
        if (double.TryParse(PerfFontSizeBox.Text, NumberStyles.Float, CultureInfo.InvariantCulture, out double fs))
            cfg.FontSize = fs;
        if (int.TryParse(PerfSpacingBox.Text, NumberStyles.Integer, CultureInfo.InvariantCulture, out int sp))
            cfg.ItemSpacing = sp;

        cfg.ColorLow = PerfColorLowBox.Text.Trim();
        cfg.ColorMedium = PerfColorMedBox.Text.Trim();
        cfg.ColorHigh = PerfColorHighBox.Text.Trim();
        cfg.ColorCritical = PerfColorCritBox.Text.Trim();

        cfg.DefenderAlertEnabled = PerfDefAlertEnableCheck.IsChecked == true;
        if (double.TryParse(PerfDefThresholdBox.Text, NumberStyles.Float, CultureInfo.InvariantCulture, out double th))
            cfg.DefenderAlertCpuThreshold = th;
        if (int.TryParse(PerfDefDurationBox.Text, NumberStyles.Integer, CultureInfo.InvariantCulture, out int dur))
            cfg.DefenderAlertDurationSeconds = dur;

        cfg.MetricOrder = _perfMetricsItems.Select(m => m.Kind).ToList();
        cfg.EnabledMetrics = _perfMetricsItems.Where(m => m.IsEnabled).Select(m => m.Kind).ToList();

        cfg.Normalize();
        return cfg;
    }

    private void RefreshDefenderSpikesGrid()
    {
        var incidents = _perfService.SpikeTracker.GetRecentIncidents(50);
        PerfSpikesGrid.ItemsSource = incidents.Select(i => new SpikeRowVm(
            TimeText: i.StartedUtc.ToLocalTime().ToString("yyyy-MM-dd HH:mm:ss"),
            DurationText: $"{i.DurationSeconds:0.0}s",
            PeakText: $"{i.PeakCpuPercent:0.0}%",
            DevToolsText: i.CorrelatedDevProcesses.Count > 0 ? string.Join(", ", i.CorrelatedDevProcesses) : "-",
            TopProcsText: string.Join(", ", i.TopProcesses)
        )).ToList();
    }

    private async void OnPerfSaveSettingsClick(object sender, RoutedEventArgs e)
    {
        var perfCfg = ReadPerformanceConfigFromUi();
        PerformanceMonitorService.SetWindowsAutoStart(perfCfg.AutoStartWithWindows);

        _currentConfig.PerformanceMonitor = perfCfg;
        _perfService.UpdateConfig(perfCfg);

        try
        {
            await _client.SaveConfigAsync(_currentConfig);
        }
        catch
        {
            // Keep performance monitor independent even if antivirus service pipe is unavailable
            new ConfigStore().Save(_currentConfig);
        }

        BindPerformanceConfigToUi(perfCfg);
        FooterStatusText.Text = LocalizationManager.Get("PerfSavedMsg");
    }

    private void OnPerfOpenDetailClick(object sender, RoutedEventArgs e)
    {
        _openPerfDetailAction();
    }

    private void OnPerfExportCsvClick(object sender, RoutedEventArgs e)
    {
        var dialog = new Microsoft.Win32.SaveFileDialog
        {
            Title = LocalizationManager.Get("PerfExportCsvTitle"),
            Filter = "CSV (*.csv)|*.csv|All Files (*.*)|*.*",
            FileName = $"MinimalAD-PerfHistory-{DateTime.Now:yyyyMMdd-HHmmss}.csv"
        };
        if (dialog.ShowDialog() != true)
        {
            return;
        }

        _perfService.History.ExportCsv(dialog.FileName, HistoryTimeRange.Hours24);
        FooterStatusText.Text = LocalizationManager.Format("PerfExportedCsvFmt", dialog.FileName);
    }

    private async void OnPerfRestoreDefaultsClick(object sender, RoutedEventArgs e)
    {
        var defaults = PerformanceMonitorConfig.CreateDefault();
        _currentConfig.PerformanceMonitor = defaults;
        PerformanceMonitorService.SetWindowsAutoStart(defaults.AutoStartWithWindows);
        _perfService.UpdateConfig(defaults);

        try
        {
            await _client.SaveConfigAsync(_currentConfig);
        }
        catch
        {
            new ConfigStore().Save(_currentConfig);
        }

        BindPerformanceConfigToUi(defaults);
        FooterStatusText.Text = LocalizationManager.Get("PerfRestoredMsg");
    }

    private void OnPerfClearSpikesClick(object sender, RoutedEventArgs e)
    {
        _perfService.SpikeTracker.ClearHistory();
        RefreshDefenderSpikesGrid();
    }

    private void OnPerfMoveUpClick(object sender, RoutedEventArgs e)
    {
        int idx = PerfMetricsList.SelectedIndex;
        if (idx > 0)
        {
            _perfMetricsItems.Move(idx, idx - 1);
            PerfMetricsList.SelectedIndex = idx - 1;
        }
    }

    private void OnPerfMoveDownClick(object sender, RoutedEventArgs e)
    {
        int idx = PerfMetricsList.SelectedIndex;
        if (idx >= 0 && idx < _perfMetricsItems.Count - 1)
        {
            _perfMetricsItems.Move(idx, idx + 1);
            PerfMetricsList.SelectedIndex = idx + 1;
        }
    }

    private void OnPerfMetricsPreviewMouseDown(object sender, MouseButtonEventArgs e)
    {
        _dragStartPoint = e.GetPosition(null);
    }

    private void OnPerfMetricsMouseMove(object sender, System.Windows.Input.MouseEventArgs e)
    {
        if (e.LeftButton != MouseButtonState.Pressed) return;
        var diff = _dragStartPoint - e.GetPosition(null);
        if (Math.Abs(diff.X) < SystemParameters.MinimumHorizontalDragDistance &&
            Math.Abs(diff.Y) < SystemParameters.MinimumVerticalDragDistance)
        {
            return;
        }

        if (FindAncestor<ListBoxItem>((DependencyObject)e.OriginalSource) is { DataContext: PerfMetricOptionVm item })
        {
            DragDrop.DoDragDrop(PerfMetricsList, item, System.Windows.DragDropEffects.Move);
        }
    }

    private void OnPerfMetricsDrop(object sender, System.Windows.DragEventArgs e)
    {
        if (!e.Data.GetDataPresent(typeof(PerfMetricOptionVm))) return;
        var source = (PerfMetricOptionVm)e.Data.GetData(typeof(PerfMetricOptionVm));
        var targetItem = FindAncestor<ListBoxItem>((DependencyObject)e.OriginalSource);
        if (targetItem?.DataContext is not PerfMetricOptionVm target || ReferenceEquals(source, target))
        {
            return;
        }

        int oldIdx = _perfMetricsItems.IndexOf(source);
        int newIdx = _perfMetricsItems.IndexOf(target);
        if (oldIdx >= 0 && newIdx >= 0)
        {
            _perfMetricsItems.Move(oldIdx, newIdx);
            PerfMetricsList.SelectedIndex = newIdx;
        }
    }

    private static T? FindAncestor<T>(DependencyObject? current) where T : DependencyObject
    {
        while (current is not null)
        {
            if (current is T match) return match;
            current = VisualTreeHelper.GetParent(current);
        }
        return null;
    }

    private void OnPerfColorBoxChanged(object sender, TextChangedEventArgs e)
    {
        UpdateColorSwatches();
    }

    private void UpdateColorSwatches()
    {
        if (PerfColorLowBox is null || PerfColorMedBox is null || PerfColorHighBox is null || PerfColorCritBox is null)
            return;
        SetSwatch(PerfColorLowSwatch, PerfColorLowBox.Text, "#10B981");
        SetSwatch(PerfColorMedSwatch, PerfColorMedBox.Text, "#EAB308");
        SetSwatch(PerfColorHighSwatch, PerfColorHighBox.Text, "#F97316");
        SetSwatch(PerfColorCritSwatch, PerfColorCritBox.Text, "#EF4444");
    }

    private static void SetSwatch(Border? swatch, string? hex, string fallback)
    {
        if (swatch is null) return;
        try
        {
            swatch.Background = new SolidColorBrush((System.Windows.Media.Color)System.Windows.Media.ColorConverter.ConvertFromString(hex ?? fallback));
        }
        catch
        {
            swatch.Background = new SolidColorBrush((System.Windows.Media.Color)System.Windows.Media.ColorConverter.ConvertFromString(fallback));
        }
    }

    private sealed class PerfMetricOptionVm
    {
        public PerfMetricOptionVm(PerfMetricKind kind, string code, string description, bool isEnabled)
        {
            Kind = kind;
            Code = code;
            Description = description;
            IsEnabled = isEnabled;
        }

        public PerfMetricKind Kind { get; }
        public string Code { get; }
        public string Description { get; }
        public bool IsEnabled { get; set; }
    }

    private sealed record SpikeRowVm(string TimeText, string DurationText, string PeakText, string DevToolsText, string TopProcsText);
}
