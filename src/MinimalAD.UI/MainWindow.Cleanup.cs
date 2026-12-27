using System.Windows;
using MinimalAD.Core.Cleanup;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;

namespace MinimalAD.UI;

/// <summary>The cleanup tab. It scans when the user asks for it; files are deleted after the user selects categories and confirms.</summary>
public partial class MainWindow
{
    private readonly Dictionary<CleanupCategory, CleanupResult> _cleanupFound = [];
    private readonly HashSet<CleanupCategory> _cleanupSelected = CleanupCatalog.All.Where(CleanupCatalog.SelectedByDefault).ToHashSet();
    private IReadOnlyList<CleanupResult>? _cleanupDone;
    /// <summary>Not null while scanning or cleaning.</summary>
    private CancellationTokenSource? _cleanupCancel;

    private sealed record CleanupRow(CleanupCategory Category, string Name, string Description, string Location, string Size, string Files,
        string Notes, bool CanSelect, bool IsSelected, Visibility AdminLabel, Visibility NotesVisibility);

    private static string CategoryName(CleanupCategory category) => LocalizationManager.Get($"CleanupName_{category}");

    private bool IsCleanable(CleanupCategory category) =>
        _cleanupFound.GetValueOrDefault(category) is { Status: CleanupStatus.Done, Files: > 0 };

    private List<CleanupCategory> CategoriesToClean() =>
        CleanupCatalog.All.Where(c => _cleanupSelected.Contains(c) && IsCleanable(c)).ToList();

    private async void OnCleanupScanClick(object sender, RoutedEventArgs e) => await ScanCleanupAsync(elevate: false);

    private async void OnCleanupAdminScanClick(object sender, RoutedEventArgs e) => await ScanCleanupAsync(elevate: true);

    private void OnCleanupCancelClick(object sender, RoutedEventArgs e)
    {
        CleanupCancelBtn.IsEnabled = false;
        _cleanupCancel?.Cancel();
    }

    private void OnCleanupSelectClick(object sender, RoutedEventArgs e)
    {
        if (sender is not System.Windows.Controls.CheckBox { DataContext: CleanupRow row } box)
        {
            return;
        }
        if (box.IsChecked == true)
        {
            _cleanupSelected.Add(row.Category);
        }
        else
        {
            _cleanupSelected.Remove(row.Category);
        }
        ShowCleanupSelection();
    }

    private async Task ScanCleanupAsync(bool elevate)
    {
        if (_cleanupCancel is not null)
        {
            return;
        }
        // The administrator scan only fills the gaps.
        var categories = elevate ? CleanupCatalog.All.Where(CleanupCatalog.NeedsAdmin).ToList() : CleanupCatalog.All;
        var results = await RunCleanupAsync(false, elevate, categories);
        foreach (var result in results)
        {
            // Without a complete scan, the earlier numbers are still the best ones.
            if (result.Status is not (CleanupStatus.Cancelled or CleanupStatus.Declined) || !_cleanupFound.ContainsKey(result.Category))
            {
                _cleanupFound[result.Category] = result;
            }
        }
        CleanupScanBtn.SetResourceReference(ContentProperty, "CleanupScan");
        ShowCleanup();
        FooterStatusText.Text = LocalizationManager.Get(
            results.Any(r => r.Status == CleanupStatus.Declined) ? "CleanupScanDeclined"
            : results.Any(r => r.Status == CleanupStatus.Cancelled) ? "CleanupScanCancelled"
            : "CleanupScanDone");
    }

    private async void OnCleanupCleanClick(object sender, RoutedEventArgs e)
    {
        var categories = CategoriesToClean();
        if (_cleanupCancel is not null || categories.Count == 0 || !ConfirmCleanup(categories))
        {
            return;
        }

        _cleanupDone = null;
        var done = await RunCleanupAsync(true, elevate: true, categories);
        if (done.Any(r => r.Status == CleanupStatus.Declined))
        {
            ShowCleanup();
            FooterStatusText.Text = LocalizationManager.Get("CleanupDeclined");
            return;
        }
        // Read again what is left, instead of guessing.
        _cleanupDone = done;
        foreach (var result in done)
        {
            _cleanupFound.Remove(result.Category);
        }
        foreach (var result in await RunCleanupAsync(false, elevate: false, categories))
        {
            _cleanupFound[result.Category] = result;
        }
        ShowCleanup();
        FooterStatusText.Text = CleanupTotalText(done);
    }

    private bool ConfirmCleanup(List<CleanupCategory> categories)
    {
        var lines = categories.Select(c => LocalizationManager.Format("CleanupConfirmLineFmt",
            CategoryName(c), FormatSize(_cleanupFound[c].Bytes), _cleanupFound[c].Files));
        string text = LocalizationManager.Format("CleanupConfirmFmt",
            string.Join("\n", lines), FormatSize(categories.Sum(c => _cleanupFound[c].Bytes)));
        foreach (var category in categories.Where(c => !CleanupCatalog.SelectedByDefault(c)))
        {
            text += "\n\n" + CategoryName(category) + ": " + LocalizationManager.Get($"CleanupWarning_{category}");
        }
        if (categories.Any(CleanupCatalog.NeedsAdmin) && !Environment.IsPrivilegedProcess)
        {
            text += "\n\n" + LocalizationManager.Get("CleanupConfirmAdmin");
        }
        return System.Windows.MessageBox.Show(this, text, "MinimalAD",
            MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes;
    }

    private async Task<IReadOnlyList<CleanupResult>> RunCleanupAsync(bool delete, bool elevate, IReadOnlyCollection<CleanupCategory> categories)
    {
        using var cancel = new CancellationTokenSource();
        _cleanupCancel = cancel;
        CleanupProgressText.Text = LocalizationManager.Get(delete ? "CleanupCleaning" : "CleanupScanning");
        ShowCleanup();
        // Created here, so that the reports arrive on this thread.
        var progress = new Progress<CleanupResult>(r => CleanupProgressText.Text = LocalizationManager.Format(
            delete ? "CleanupCleaningFmt" : "CleanupScanningFmt", CategoryName(r.Category), FormatSize(r.Bytes), r.Files));
        try
        {
            return await SystemCleaner.RunAsync(delete, elevate, categories, ((IProgress<CleanupResult>)progress).Report, cancel.Token);
        }
        catch (Exception)
        {
            return categories.Select(c => new CleanupResult(c, CleanupStatus.Failed)).ToList();
        }
        finally
        {
            _cleanupCancel = null;
        }
    }

    private void ShowCleanup()
    {
        bool busy = _cleanupCancel is not null;
        // Categories with nothing to clean are left out. Those not scanned yet, or with a problem, are shown.
        CleanupList.ItemsSource = CleanupCatalog.All
            .Where(c => _cleanupFound.GetValueOrDefault(c) is not { Status: CleanupStatus.Done, Files: 0 })
            .Select(CreateCleanupRow).ToList();
        CleanupList.IsEnabled = !busy;
        CleanupList.Opacity = busy ? 0.25 : 1;
        CleanupLoadingPanel.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        CleanupScanBtn.IsEnabled = !busy;
        CleanupCancelBtn.IsEnabled = busy;
        CleanupAdminScanBtn.IsEnabled = !busy && _cleanupFound.Values.Any(r => r.Status == CleanupStatus.NeedsAdmin);
        CleanupResultText.Visibility = _cleanupDone is null ? Visibility.Collapsed : Visibility.Visible;
        CleanupResultText.Text = _cleanupDone is null ? ""
            : string.Join("\n", _cleanupDone.Select(DescribeCleaned).Prepend(CleanupTotalText(_cleanupDone)));
        ShowCleanupSelection();
    }

    private void ShowCleanupSelection()
    {
        var categories = CategoriesToClean();
        CleanupCleanBtn.IsEnabled = _cleanupCancel is null && categories.Count > 0;
        // The highlighted button is the next step: scan first, then clean what was found.
        CleanupScanBtn.Style = (Style)FindResource(categories.Count > 0 ? "SecondaryButton" : "PrimaryButton");
        CleanupCleanBtn.Style = (Style)FindResource(categories.Count > 0 ? "PrimaryButton" : "SecondaryButton");
        string found = FormatSize(_cleanupFound.Values.Where(r => r.Status == CleanupStatus.Done).Sum(r => r.Bytes));
        CleanupSummaryText.Text = _cleanupFound.Count == 0 ? ""
            : !CleanupCatalog.All.Any(IsCleanable) ? LocalizationManager.Get("CleanupNothing")
            : categories.Count == 0 ? LocalizationManager.Format("CleanupFoundFmt", found)
            : LocalizationManager.Format("CleanupSummaryFmt", categories.Count, FormatSize(categories.Sum(c => _cleanupFound[c].Bytes)), found);
    }

    private CleanupRow CreateCleanupRow(CleanupCategory category)
    {
        var found = _cleanupFound.GetValueOrDefault(category);
        bool known = found is { Status: CleanupStatus.Done };
        string notes = found is null ? "" : DescribeKept(found);
        var places = CleanupCatalog.GetRoots(category).Select(r => r.Pattern == "*" ? r.Path : $@"{r.Path}\{r.Pattern}").ToList();
        return new CleanupRow(
            category,
            CategoryName(category),
            LocalizationManager.Get($"CleanupDesc_{category}"),
            places.Count == 0 ? LocalizationManager.Get("CleanupAllDrives") : string.Join("\n", places),
            known ? FormatSize(found!.Bytes) : "-",
            known ? LocalizationManager.Format("CleanupFilesFmt", found!.Files) : "",
            notes,
            IsCleanable(category),
            IsCleanable(category) && _cleanupSelected.Contains(category),
            CleanupCatalog.NeedsAdmin(category) ? Visibility.Visible : Visibility.Collapsed,
            notes.Length > 0 ? Visibility.Visible : Visibility.Collapsed);
    }

    /// <summary>What went wrong, if anything, and which files are kept for what reason.</summary>
    private static string DescribeKept(CleanupResult result)
    {
        var parts = new List<string>();
        if (result.Status != CleanupStatus.Done)
        {
            parts.Add(LocalizationManager.Get($"CleanupStatus_{result.Status}"));
        }
        foreach (var (key, count) in new[]
                 {
                     ("CleanupKeptRecentFmt", result.Recent), ("CleanupKeptInUseFmt", result.InUse),
                     ("CleanupKeptDeniedFmt", result.Denied), ("CleanupKeptLinksFmt", result.Links)
                 })
        {
            if (count > 0)
            {
                parts.Add(LocalizationManager.Format(key, count));
            }
        }
        return string.Join("; ", parts);
    }

    private static string DescribeCleaned(CleanupResult result)
    {
        string text = LocalizationManager.Format("CleanupDoneLineFmt", CategoryName(result.Category), FormatSize(result.Bytes), result.Files);
        string kept = DescribeKept(result);
        return kept.Length > 0 ? $"{text} {kept}" : text;
    }

    private static string CleanupTotalText(IReadOnlyList<CleanupResult> results) => LocalizationManager.Format(
        results.Any(r => r.Status == CleanupStatus.Cancelled) ? "CleanupStoppedFmt" : "CleanupDoneFmt",
        FormatSize(results.Sum(r => r.Bytes)), results.Sum(r => r.Files), results.Sum(r => r.Recent + r.InUse + r.Denied + r.Links));

    internal static string FormatSize(long bytes)
    {
        string[] units = LocalizationManager.Get("CleanupUnits").Split(',');
        double value = bytes;
        int unit = 0;
        while (value >= 1024 && unit < units.Length - 1)
        {
            value /= 1024;
            unit++;
        }
        return $"{value.ToString(unit < 2 ? "0" : "0.0")} {units[unit]}";
    }
}
