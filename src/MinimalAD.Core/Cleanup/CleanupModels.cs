namespace MinimalAD.Core.Cleanup;

public enum CleanupCategory
{
    UserTemp,
    Thumbnails,
    WindowsTemp,
    UserCrashReports,
    SystemCrashReports,
    UpdateDownloads,
    RecycleBin
}

public enum CleanupStatus
{
    Done,
    /// <summary>Windows only shows the content to administrators, so the numbers are not known yet.</summary>
    NeedsAdmin,
    /// <summary>An installed update waits for a restart and may still need its files.</summary>
    WaitingForRestart,
    Cancelled,
    /// <summary>The user did not give administrator approval.</summary>
    Declined,
    Failed
}

/// <summary>The outcome of scanning or cleaning one category. All other counts are files that are kept.</summary>
/// <param name="Files">Files that can be deleted, or after cleaning, files that were deleted.</param>
/// <param name="Bytes">Size of <paramref name="Files"/>.</param>
/// <param name="Recent">Changed too recently, or in the same temporary folder as such a file.</param>
/// <param name="InUse">Open in a program, or in the same temporary folder as such a file. Only known after cleaning.</param>
/// <param name="Denied">Files and folders Windows did not let us read or delete.</param>
/// <param name="Links">Links to other places, which are never followed.</param>
public sealed record CleanupResult(
    CleanupCategory Category,
    CleanupStatus Status = CleanupStatus.Done,
    long Files = 0,
    long Bytes = 0,
    long Recent = 0,
    long InUse = 0,
    long Denied = 0,
    long Links = 0);

/// <summary>A folder whose content may be deleted. The folder itself always stays.</summary>
/// <param name="Path">Full path without links; if it leads anywhere else, nothing is touched.</param>
/// <param name="Pattern">Files directly in the folder that count.</param>
/// <param name="Subfolders">Whether everything below the folder's subfolders counts too.</param>
/// <param name="KeepTogether">
/// Treats each direct subfolder as one item: it is kept entirely when anything in it is recent or in use, because a
/// program may still need the rest. Emptied subfolders are removed.
/// </param>
public sealed record CleanupRoot(string Path, TimeSpan MinimumAge, string Pattern = "*", bool Subfolders = true, bool KeepTogether = true);
