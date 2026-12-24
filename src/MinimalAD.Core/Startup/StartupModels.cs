namespace MinimalAD.Core.Startup;

public enum StartupSource
{
    RunCurrentUser,
    RunAllUsers,
    RunOnceCurrentUser,
    RunOnceAllUsers,
    FolderCurrentUser,
    FolderAllUsers,
    TaskAtLogon,
    TaskAtBoot
}

public enum StartupState
{
    /// <summary>The setting that turns the item on or off could not be read.</summary>
    Unknown,
    Enabled,
    Disabled
}

public enum SignatureState
{
    /// <summary>There is no file to check, or it could not be read.</summary>
    NotChecked,
    Valid,
    NotSigned,
    /// <summary>There is a signature, but Windows does not accept it.</summary>
    Invalid
}

/// <summary>Facts worth a look. None of them means that an item is malicious.</summary>
[Flags]
public enum StartupNotes
{
    None = 0,
    FileMissing = 1,
    /// <summary>The command does not lead to a file that can be named.</summary>
    FileUnknown = 2,
    NotSigned = 4,
    InvalidSignature = 8,
    /// <summary>The file exists, but its signature could not be checked.</summary>
    SignatureUnchecked = 16,
    TempFolder = 32,
    /// <summary>The file is on another computer and was not opened.</summary>
    NetworkFile = 64,
    /// <summary>A Windows program such as PowerShell runs whatever the command line says.</summary>
    RunsCommand = 128
}

/// <param name="Location">Registry key, folder or task path the item comes from.</param>
/// <param name="FilePath">The program, or the script or library that a Windows host program loads.</param>
/// <param name="Switch">How to turn the item on or off; null when Windows has no switch that would do it.</param>
/// <param name="Publisher">The signer when <paramref name="Signature"/> is valid; otherwise the unverified name in the file.</param>
public sealed record StartupItem(
    string Name,
    StartupSource Source,
    string Location,
    string Command,
    string? FilePath,
    StartupState State,
    SignatureState Signature,
    string? Publisher,
    StartupNotes Notes,
    StartupSwitch? Switch = null)
{
    /// <summary>Windows' own tasks are left alone, because turning them off can break Windows.</summary>
    public bool CanSwitch => Switch is not null && State != StartupState.Unknown && !IsWindowsTask;

    /// <summary>
    /// A task in Windows' own task folder that runs a file signed by Windows and has nothing to point out.
    /// There are dozens of them, so the list can leave them out.
    /// </summary>
    public bool IsWindowsTask =>
        Source is StartupSource.TaskAtLogon or StartupSource.TaskAtBoot &&
        Location.StartsWith(@"\Microsoft\Windows\", StringComparison.OrdinalIgnoreCase) &&
        Signature == SignatureState.Valid &&
        Publisher?.StartsWith("Microsoft Windows", StringComparison.Ordinal) == true &&
        Notes == StartupNotes.None;
}

/// <summary>A place that could not be read, so its items are missing from the list.</summary>
public sealed record StartupReadError(string Location, bool AccessDenied, string Message);

/// <param name="TasksMayBeHidden">
/// Without administrator rights, Task Scheduler leaves out tasks the user may not see and does not say so.
/// </param>
public sealed record StartupReport(
    IReadOnlyList<StartupItem> Items,
    IReadOnlyList<StartupReadError> Errors,
    bool TasksMayBeHidden);
