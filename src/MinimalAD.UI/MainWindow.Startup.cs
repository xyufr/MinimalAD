using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media.Animation;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Startup;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;

namespace MinimalAD.UI;

/// <summary>The startup programs tab. It is read the first time it is opened, not when the app starts.</summary>
public partial class MainWindow
{
    private StartupReport? _startupReport;
    private bool _startupLoading;
    private bool _startupSwitching;

    private sealed record StartupRow(StartupItem Item, string Name, string State, string Publisher, string Source, string Notes, string File,
        Visibility TaskLabel);

    private void ApplyLocalizedStartupHeaders()
    {
        ColStartupName.Header = LocalizationManager.Get("StartupColName");
        ColStartupState.Header = LocalizationManager.Get("StartupColState");
        ColStartupPublisher.Header = LocalizationManager.Get("StartupColPublisher");
        ColStartupSource.Header = LocalizationManager.Get("StartupColSource");
        ColStartupNotes.Header = LocalizationManager.Get("StartupColNotes");
        ColStartupFile.Header = LocalizationManager.Get("ColFilePath");
    }

    private void OnMainTabsSizeChanged(object sender, SizeChangedEventArgs e) => FitMainTabs();

    /// <summary>Takes the widest tab spacing that keeps all tabs on one line, which depends on the language.</summary>
    private void FitMainTabs()
    {
        var tabs = MainTabControl.Items.OfType<TabItem>().ToList();
        foreach (string? spacing in new[] { null, "Compact", "TextOnly" })
        {
            MainTabControl.Tag = spacing;
            MainTabControl.UpdateLayout();
            // A little room for the panel's own margin.
            if (tabs.Sum(t => t.DesiredSize.Width) + 8 <= MainTabControl.ActualWidth)
            {
                break;
            }
        }
    }

    private async void OnMainTabChanged(object sender, SelectionChangedEventArgs e)
    {
        // Lists inside the tabs raise the same event.
        if (e.OriginalSource == MainTabControl && StartupTab.IsSelected && _startupReport is null)
        {
            await LoadStartupAsync();
        }
        else if (e.OriginalSource == MainTabControl && CleanupTab.IsSelected && _cleanupFound.Count == 0)
        {
            await ScanCleanupAsync(elevate: false);
        }
        else if (e.OriginalSource == MainTabControl && DiskUsageTab.IsSelected)
        {
            await DiskUsageView.OpenAsync();
        }
    }

    private async void OnStartupRefreshClick(object sender, RoutedEventArgs e) => await LoadStartupAsync();

    private void OnStartupFilterClick(object sender, RoutedEventArgs e) => ShowStartupReport();

    private async Task LoadStartupAsync()
    {
        if (_startupLoading || _startupSwitching)
        {
            return;
        }
        _startupLoading = true;
        StartupRefreshBtn.IsEnabled = false;
        ShowStartupDetail();
        ShowStartupLoading(true);
        try
        {
            _startupReport = await StartupInventory.ReadAsync();
        }
        catch (Exception ex)
        {
            _startupReport = new StartupReport([], [new StartupReadError(LocalizationManager.Get("StartupTitle"), false, ex.Message)], false);
        }
        finally
        {
            _startupLoading = false;
            ShowStartupLoading(false);
            StartupRefreshBtn.IsEnabled = true;
        }
        ShowStartupReport();
    }

    /// <summary>Shows the spinner over the dimmed old list, then fades the new list in.</summary>
    private void ShowStartupLoading(bool loading)
    {
        StartupLoadingPanel.Visibility = loading ? Visibility.Visible : Visibility.Collapsed;
        StartupGrid.IsHitTestVisible = !loading;
        StartupGrid.Opacity = loading ? 0.25 : 1;
        // Null ends an earlier fade, so that the value above counts again.
        StartupGrid.BeginAnimation(OpacityProperty, loading || !SystemParameters.ClientAreaAnimation
            ? null
            : new DoubleAnimation(0, 1, TimeSpan.FromMilliseconds(250)) { FillBehavior = FillBehavior.Stop });
    }

    private void ShowStartupReport()
    {
        if (_startupReport is not { } report)
        {
            return;
        }

        var selected = (StartupGrid.SelectedItem as StartupRow)?.Item;
        bool hideWindows = StartupHideWindowsCheck.IsChecked == true;
        bool enabledOnly = StartupEnabledOnlyCheck.IsChecked == true;
        var candidates = report.Items.Where(i => !hideWindows || !i.IsWindowsTask).ToList();
        // An unknown state is shown, because the item may well be on.
        var rows = candidates
            .Where(i => !enabledOnly || i.State != StartupState.Disabled)
            .OrderBy(i => i.State == StartupState.Disabled)
            .Select(CreateStartupRow)
            .ToList();
        StartupGrid.ItemsSource = rows;
        StartupGrid.SelectedItem = rows.FirstOrDefault(r => r.Item == selected);
        ShowStartupDetail();

        StartupSummaryText.Text = LocalizationManager.Format("StartupSummaryFmt",
            rows.Count,
            rows.Count(r => r.Item.State == StartupState.Enabled),
            rows.Count(r => r.Item.Notes != StartupNotes.None),
            candidates.Count - rows.Count,
            report.Items.Count - candidates.Count);

        var notices = report.Errors
            .Select(e => e.AccessDenied
                ? LocalizationManager.Format("StartupDeniedFmt", e.Location)
                : LocalizationManager.Format("StartupErrorFmt", e.Location, e.Message))
            .ToList();
        StartupNoticeText.Text = string.Join("\n", notices);
        StartupNoticeText.Visibility = notices.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        // The normal case without administrator rights, so it is not shown as a warning.
        StartupTasksHiddenText.Visibility = report.TasksMayBeHidden ? Visibility.Visible : Visibility.Collapsed;
    }

    private static StartupRow CreateStartupRow(StartupItem item)
    {
        string publisher = item.Publisher is null ? "-"
            : item.Signature == SignatureState.Valid ? item.Publisher
            : LocalizationManager.Format("StartupUnverifiedFmt", item.Publisher);
        var notes = Enum.GetValues<StartupNotes>()
            .Where(n => n != StartupNotes.None && item.Notes.HasFlag(n))
            .Select(n => LocalizationManager.Get($"StartupNote_{n}"));
        return new StartupRow(
            item,
            item.Name,
            LocalizationManager.Get($"StartupState_{item.State}"),
            publisher,
            LocalizationManager.Get($"StartupSource_{item.Source}"),
            string.Join("; ", notes),
            item.FilePath ?? item.Command,
            item.Source is StartupSource.TaskAtLogon or StartupSource.TaskAtBoot ? Visibility.Visible : Visibility.Collapsed);
    }

    private void OnStartupSelectionChanged(object sender, SelectionChangedEventArgs e) => ShowStartupDetail();

    private void ShowStartupDetail()
    {
        var row = StartupGrid.SelectedItem as StartupRow;
        bool hasFile = row?.Item.FilePath is not null &&
                       (row.Item.Notes & (StartupNotes.FileMissing | StartupNotes.FileUnknown | StartupNotes.NetworkFile)) == 0;
        StartupOpenBtn.IsEnabled = hasFile;
        StartupScanBtn.IsEnabled = hasFile;
        ShowStartupToggle(row?.Item);
        StartupDetailText.Visibility = row is null ? Visibility.Collapsed : Visibility.Visible;
        if (row is null)
        {
            return;
        }

        var lines = new List<string>
        {
            LocalizationManager.Get("StartupDetailCommand") + row.Item.Command,
            LocalizationManager.Get("StartupDetailLocation") + row.Item.Location
        };
        if (row.Item.FilePath is { } path && !row.Item.Command.Contains(path, StringComparison.OrdinalIgnoreCase))
        {
            lines.Insert(1, LocalizationManager.Get("StartupDetailFile") + path);
        }
        if (row.Notes.Length > 0)
        {
            lines.Add(LocalizationManager.Get("StartupDetailNotes") + row.Notes);
        }
        StartupDetailText.Text = string.Join("\n", lines);
    }

    private void ShowStartupToggle(StartupItem? item)
    {
        StartupToggleBtn.SetResourceReference(ContentProperty, item?.State == StartupState.Disabled ? "StartupEnable" : "StartupDisable");
        StartupToggleBtn.IsEnabled = item?.CanSwitch == true && !_startupLoading && !_startupSwitching;
        StartupToggleBtn.ToolTip = LocalizationManager.Get(item is { CanSwitch: false } ? "StartupNoSwitchHint" : "StartupToggleHint");
    }

    private async void OnStartupToggleClick(object sender, RoutedEventArgs e)
    {
        if (_startupLoading || _startupSwitching ||
            (StartupGrid.SelectedItem as StartupRow)?.Item is not { CanSwitch: true, Switch: { } control } item)
        {
            return;
        }
        bool enable = item.State == StartupState.Disabled;
        // Unlike the other switches, this one also stops the task's other schedules.
        if (!enable && control.Kind == StartupSwitchKind.Task &&
            System.Windows.MessageBox.Show(this, LocalizationManager.Format("StartupTaskConfirmFmt", item.Name), "MinimalAD",
                MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) != MessageBoxResult.Yes)
        {
            return;
        }

        _startupSwitching = true;
        StartupRefreshBtn.IsEnabled = false;
        ShowStartupDetail();
        StartupSwitchResult result;
        try
        {
            result = await StartupSwitcher.SetAsync(control, enable);
        }
        catch (Exception)
        {
            result = StartupSwitchResult.Failed;
        }
        finally
        {
            _startupSwitching = false;
            StartupRefreshBtn.IsEnabled = true;
        }

        if (result == StartupSwitchResult.Done && _startupReport is { } report)
        {
            // The new state was read back, so the slow signature checks need not run again.
            var state = enable ? StartupState.Enabled : StartupState.Disabled;
            _startupReport = report with
            {
                Items = report.Items.Select(i => i.Switch == control ? i with { State = state } : i).ToList()
            };
            ShowStartupReport();
            StartupGrid.SelectedItem = StartupGrid.Items.OfType<StartupRow>().FirstOrDefault(r => r.Item == item with { State = state });
            if (StartupGrid.SelectedItem is { } row)
            {
                StartupGrid.ScrollIntoView(row);
            }
        }
        ShowStartupDetail();
        FooterStatusText.Text = LocalizationManager.Format(result switch
        {
            StartupSwitchResult.Done when enable => "StartupEnabledFmt",
            // The item has just left the list, so say how to get it back.
            StartupSwitchResult.Done => StartupEnabledOnlyCheck.IsChecked == true ? "StartupDisabledHiddenFmt" : "StartupDisabledFmt",
            StartupSwitchResult.Cancelled => "StartupSwitchCancelledFmt",
            StartupSwitchResult.NotFound => "StartupSwitchNotFoundFmt",
            _ => "StartupSwitchFailedFmt"
        }, item.Name);
    }

    /// <summary>The file of the selected row, or null after telling the user that it is gone.</summary>
    private string? GetSelectedStartupFile()
    {
        string? path = (StartupGrid.SelectedItem as StartupRow)?.Item.FilePath;
        if (path is not null && !File.Exists(path))
        {
            FooterStatusText.Text = LocalizationManager.Get("StartupFileGone");
            return null;
        }
        return path;
    }

    private void OnStartupOpenLocationClick(object sender, RoutedEventArgs e)
    {
        if (GetSelectedStartupFile() is not { } path)
        {
            return;
        }
        try
        {
            using var explorer = Process.Start("explorer.exe", $"/select,\"{path}\"");
        }
        catch (Exception ex) when (ex is Win32Exception or InvalidOperationException)
        {
            FooterStatusText.Text = ex.Message;
        }
    }

    private async void OnStartupScanClick(object sender, RoutedEventArgs e)
    {
        if (GetSelectedStartupFile() is not { } path)
        {
            return;
        }
        StartupScanBtn.IsEnabled = false;
        try
        {
            var result = await RunFileScanAsync(path);
            if (result.Verdict == ScanVerdict.MalwareDetected)
            {
                // The file may be in quarantine now.
                await LoadStartupAsync();
            }
        }
        finally
        {
            ShowStartupDetail();
        }
    }
}
