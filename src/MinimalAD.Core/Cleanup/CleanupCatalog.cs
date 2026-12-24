using Microsoft.Win32;

namespace MinimalAD.Core.Cleanup;

/// <summary>
/// The fixed list of places that can be cleaned. Paths come from Windows itself and not from variables such as TEMP,
/// which can point anywhere.
/// </summary>
public static class CleanupCatalog
{
    public static readonly TimeSpan TempAge = TimeSpan.FromHours(24);
    public static readonly TimeSpan UpdateAge = TimeSpan.FromDays(7);

    public static readonly IReadOnlyList<CleanupCategory> All = Enum.GetValues<CleanupCategory>();

    /// <summary>
    /// Categories of the whole PC. The others belong to the current user and must not be cleaned from an elevated
    /// process, which may run as someone else.
    /// </summary>
    public static bool NeedsAdmin(CleanupCategory category) =>
        category is CleanupCategory.WindowsTemp or CleanupCategory.SystemCrashReports or CleanupCategory.UpdateDownloads;

    /// <summary>Only what programs and Windows create again by themselves.</summary>
    public static bool SelectedByDefault(CleanupCategory category) =>
        category is CleanupCategory.UserTemp or CleanupCategory.Thumbnails or CleanupCategory.WindowsTemp;

    /// <summary>The folders of a category. Empty for the recycle bin, which Windows empties itself.</summary>
    public static IReadOnlyList<CleanupRoot> GetRoots(CleanupCategory category)
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        string programData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
        if (local.Length == 0 || windows.Length == 0 || programData.Length == 0)
        {
            throw new InvalidOperationException("Windows did not return its folders.");
        }

        return category switch
        {
            CleanupCategory.UserTemp => [new(local + @"\Temp", TempAge)],
            // Rebuilt on demand, so the age does not matter.
            CleanupCategory.Thumbnails =>
                [new(local + @"\Microsoft\Windows\Explorer", TimeSpan.Zero, "thumbcache_*.db", Subfolders: false, KeepTogether: false)],
            CleanupCategory.WindowsTemp => [new(windows + @"\Temp", TempAge)],
            CleanupCategory.UserCrashReports =>
            [
                new(local + @"\CrashDumps", TempAge, "*.dmp", Subfolders: false, KeepTogether: false),
                new(local + @"\Microsoft\Windows\WER\ReportArchive", TempAge),
                new(local + @"\Microsoft\Windows\WER\ReportQueue", TempAge)
            ],
            CleanupCategory.SystemCrashReports =>
            [
                new(windows, TempAge, "MEMORY.DMP", Subfolders: false, KeepTogether: false),
                new(windows + @"\Minidump", TempAge, "*.dmp", Subfolders: false, KeepTogether: false),
                // Windows sets up the folders in here, so only their files go.
                new(windows + @"\LiveKernelReports", TempAge, "*.dmp", KeepTogether: false),
                new(programData + @"\Microsoft\Windows\WER\ReportArchive", TempAge),
                new(programData + @"\Microsoft\Windows\WER\ReportQueue", TempAge)
            ],
            CleanupCategory.UpdateDownloads => [new(windows + @"\SoftwareDistribution\Download", UpdateAge)],
            _ => []
        };
    }

    /// <summary>Reads what can be deleted and changes nothing.</summary>
    public static CleanupResult Scan(CleanupCategory category, Action<CleanupResult>? progress = null, CancellationToken token = default) =>
        Run(category, false, progress, token);

    /// <summary>Permanently deletes the content of a category.</summary>
    public static CleanupResult Clean(CleanupCategory category, Action<CleanupResult>? progress = null, CancellationToken token = default) =>
        Run(category, true, progress, token);

    private static CleanupResult Run(CleanupCategory category, bool delete, Action<CleanupResult>? progress, CancellationToken token)
    {
        try
        {
            if (token.IsCancellationRequested)
            {
                return new CleanupResult(category, CleanupStatus.Cancelled);
            }
            if (category == CleanupCategory.RecycleBin)
            {
                return RecycleBin.Run(delete);
            }
            if (category == CleanupCategory.UpdateDownloads && IsUpdateWaitingForRestart())
            {
                return new CleanupResult(category, CleanupStatus.WaitingForRestart);
            }
            var result = new CleanupRun(category, delete, DateTime.UtcNow, progress, token).Execute(GetRoots(category));
            // Part of the content is hidden, so the numbers would be too low.
            return !delete && result is { Status: CleanupStatus.Done, Denied: > 0 } && NeedsAdmin(category) && !Environment.IsPrivilegedProcess
                ? new CleanupResult(category, CleanupStatus.NeedsAdmin)
                : result;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or InvalidOperationException or System.Security.SecurityException)
        {
            return new CleanupResult(category, CleanupStatus.Failed);
        }
    }

    private static bool IsUpdateWaitingForRestart()
    {
        const string current = @"SOFTWARE\Microsoft\Windows\CurrentVersion\";
        using var update = Registry.LocalMachine.OpenSubKey(current + @"WindowsUpdate\Auto Update\RebootRequired");
        using var servicing = Registry.LocalMachine.OpenSubKey(current + @"Component Based Servicing\RebootPending");
        return update is not null || servicing is not null;
    }
}
