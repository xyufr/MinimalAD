using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.Principal;
using System.Xml;
using Microsoft.Win32;

namespace MinimalAD.Core.Startup;

/// <summary>
/// Lists programs that Windows starts at logon or boot. Only reads; nothing is changed, and files on other
/// computers are not opened.
/// </summary>
public sealed class StartupInventory
{
    private const string CurrentVersion = @"Software\Microsoft\Windows\CurrentVersion";
    private const string CurrentVersion32 = @"Software\WOW6432Node\Microsoft\Windows\CurrentVersion";

    private readonly StartupCommand _command = new(File.Exists, FindOnPath);
    private readonly Dictionary<string, FileFacts> _files = new(StringComparer.OrdinalIgnoreCase);
    private readonly List<StartupItem> _items = new();
    private readonly List<StartupReadError> _errors = new();

    private sealed record FileFacts(SignatureState Signature, string? Publisher, StartupNotes Notes);

    private StartupInventory() { }

    /// <summary>Reads on a thread of its own. Takes a few seconds, because it checks the signature of every file.</summary>
    public static Task<StartupReport> ReadAsync()
    {
        var result = new TaskCompletionSource<StartupReport>(TaskCreationOptions.RunContinuationsAsynchronously);
        var thread = new Thread(() =>
        {
            try
            {
                result.SetResult(Read());
            }
            catch (Exception ex)
            {
                result.SetException(ex);
            }
        })
        {
            IsBackground = true,
            Name = "Startup inventory"
        };
        // On other threads, Windows Installer does not resolve its shortcuts.
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        return result.Task;
    }

    private static StartupReport Read()
    {
        var inventory = new StartupInventory();
        inventory.ReadRunKeys();
        inventory.ReadFolder(Environment.SpecialFolder.Startup, StartupSource.FolderCurrentUser, Registry.CurrentUser);
        inventory.ReadFolder(Environment.SpecialFolder.CommonStartup, StartupSource.FolderAllUsers, Registry.LocalMachine);
        inventory.ReadTasks();

        using var identity = WindowsIdentity.GetCurrent();
        bool elevated = new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator);
        return new StartupReport(inventory._items, inventory._errors, TasksMayBeHidden: !elevated);
    }

    /// <summary>
    /// Reads the switch that Task Manager and Settings use. An odd first byte means off; a missing value means the
    /// item was never switched.
    /// </summary>
    public static StartupState ParseApproval(object? value) => value switch
    {
        null => StartupState.Enabled,
        byte[] { Length: > 0 } data => (data[0] & 1) == 0 ? StartupState.Enabled : StartupState.Disabled,
        _ => StartupState.Unknown
    };

    public static bool IsInTempFolder(string path) =>
        path.Contains(@"\AppData\Local\Temp\", StringComparison.OrdinalIgnoreCase) ||
        IsUnder(path, Path.GetTempPath()) ||
        IsUnder(path, Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "Temp"));

    private static bool IsUnder(string path, string folder) =>
        path.StartsWith(Path.TrimEndingDirectorySeparator(folder) + @"\", StringComparison.OrdinalIgnoreCase);

    private void ReadRunKeys()
    {
        foreach (var root in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            bool user = root == Registry.CurrentUser;
            var run = user ? StartupSource.RunCurrentUser : StartupSource.RunAllUsers;
            var once = user ? StartupSource.RunOnceCurrentUser : StartupSource.RunOnceAllUsers;
            ReadRunKey(root, CurrentVersion + @"\Run", run, "Run", user ? StartupSwitchKind.UserRun : StartupSwitchKind.MachineRun);
            ReadRunKey(root, CurrentVersion32 + @"\Run", run, "Run32", user ? StartupSwitchKind.UserRun32 : StartupSwitchKind.MachineRun32);
            // Windows has no switch for RunOnce.
            ReadRunKey(root, CurrentVersion + @"\RunOnce", once, null);
            ReadRunKey(root, CurrentVersion32 + @"\RunOnce", once, null);
        }
    }

    private void ReadRunKey(RegistryKey root, string path, StartupSource source, string? approvedName, StartupSwitchKind? kind = null)
    {
        string location = $@"{(root == Registry.CurrentUser ? "HKCU" : "HKLM")}\{path}";
        Try(location, () =>
        {
            using var key = root.OpenSubKey(path);
            if (key is null || key.ValueCount == 0)
            {
                return;
            }
            var states = approvedName is null ? _ => StartupState.Enabled : ReadApprovals(root, approvedName);
            foreach (string name in key.GetValueNames())
            {
                string? command = key.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames)?.ToString();
                if (!string.IsNullOrWhiteSpace(command))
                {
                    Add(name.Length == 0 ? "(Default)" : name, source, location, command, _command.Resolve(command), states(name),
                        kind is { } k && name.Length > 0 ? new StartupSwitch(k, name) : null);
                }
            }
        });
    }

    private Func<string, StartupState> ReadApprovals(RegistryKey root, string name)
    {
        var values = new Dictionary<string, object?>(StringComparer.OrdinalIgnoreCase);
        bool read = Try($@"{(root == Registry.CurrentUser ? "HKCU" : "HKLM")}\{StartupSwitch.ApprovedPath}{name}", () =>
        {
            using var key = root.OpenSubKey(StartupSwitch.ApprovedPath + name);
            foreach (string value in key?.GetValueNames() ?? [])
            {
                values[value] = key!.GetValue(value);
            }
        });
        return item => read ? ParseApproval(values.GetValueOrDefault(item)) : StartupState.Unknown;
    }

    private void ReadFolder(Environment.SpecialFolder folder, StartupSource source, RegistryKey root)
    {
        string path = Environment.GetFolderPath(folder, Environment.SpecialFolderOption.DoNotVerify);
        Try(path.Length == 0 ? folder.ToString() : path, () =>
        {
            if (path.Length == 0)
            {
                throw new DirectoryNotFoundException();
            }
            string[] files;
            try
            {
                files = Directory.GetFiles(path);
            }
            catch (DirectoryNotFoundException)
            {
                // Without the folder, nothing starts from it.
                return;
            }
            var states = ReadApprovals(root, "StartupFolder");
            var kind = source == StartupSource.FolderCurrentUser ? StartupSwitchKind.UserFolder : StartupSwitchKind.MachineFolder;
            foreach (string file in files)
            {
                string name = Path.GetFileName(file);
                if (!name.Equals("desktop.ini", StringComparison.OrdinalIgnoreCase))
                {
                    Try(file, () => AddFolderFile(file, name, path, source, states(name), new StartupSwitch(kind, name)));
                }
            }
        });
    }

    private void AddFolderFile(string file, string name, string folder, StartupSource source, StartupState state, StartupSwitch control)
    {
        if (!Path.GetExtension(name).Equals(".lnk", StringComparison.OrdinalIgnoreCase))
        {
            Add(name, source, folder, file, new StartupTarget(file), state, control);
            return;
        }
        var (target, arguments) = ShellShortcut.Read(file);
        string label = Path.GetFileNameWithoutExtension(name);
        if (target.Length == 0)
        {
            Add(label, source, folder, file, new StartupTarget(null), state, control);
        }
        else
        {
            Add(label, source, folder, Join(target, arguments), _command.Resolve(target, arguments), state, control);
        }
    }

    private void ReadTasks()
    {
        Try("Task Scheduler", () =>
        {
            dynamic service = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service", throwOnError: true)!)!;
            try
            {
                service.Connect();
                ReadTaskFolder(service.GetFolder(@"\"));
            }
            finally
            {
                Marshal.FinalReleaseComObject(service);
            }
        });
    }

    private void ReadTaskFolder(dynamic folder)
    {
        string path = folder.Path;
        Try($"Task Scheduler {path}", () =>
        {
            foreach (dynamic task in folder.GetTasks(1 /* TASK_ENUM_HIDDEN */))
            {
                string taskPath = task.Path;
                Try($"Task Scheduler {taskPath}", () => AddTask((string)task.Name, taskPath, (string)task.Xml, (bool)task.Enabled));
            }
        });
        Try($"Task Scheduler {path}", () =>
        {
            foreach (dynamic child in folder.GetFolders(0))
            {
                ReadTaskFolder(child);
            }
        });
    }

    private void AddTask(string name, string path, string xml, bool enabled)
    {
        if (StartupTaskXml.Parse(xml, DateTimeOffset.Now) is not { } task)
        {
            return;
        }
        var source = task.AtBoot ? StartupSource.TaskAtBoot : StartupSource.TaskAtLogon;
        var state = enabled && task.Enabled ? StartupState.Enabled : StartupState.Disabled;
        // When only the trigger is off, the task's own switch would not start it at logon or boot.
        var control = task.Enabled ? new StartupSwitch(StartupSwitchKind.Task, path) : null;
        foreach (var action in task.Actions)
        {
            if (action.Program is not null)
            {
                Add(name, source, path, Join(action.Program, action.Arguments), _command.Resolve(action.Program, action.Arguments), state, control);
            }
            else
            {
                Add(name, source, path, $"COM {action.ClassId}", new StartupTarget(FindComServer(action.ClassId)), state, control);
            }
        }
    }

    private void Add(string name, StartupSource source, string location, string command, StartupTarget target, StartupState state, StartupSwitch? control)
    {
        var facts = target.FilePath is null ? new FileFacts(SignatureState.NotChecked, null, StartupNotes.FileUnknown) : Inspect(target.FilePath);
        var notes = facts.Notes | (target.RunsCommand ? StartupNotes.RunsCommand : StartupNotes.None);
        _items.Add(new StartupItem(name, source, location, command, target.FilePath, state, facts.Signature, facts.Publisher, notes, control));
    }

    private FileFacts Inspect(string path)
    {
        if (!_files.TryGetValue(path, out var facts))
        {
            _files[path] = facts = InspectFile(path);
        }
        return facts;
    }

    private static FileFacts InspectFile(string path)
    {
        if (StartupCommand.IsNetworkPath(path) || IsNetworkDrive(path))
        {
            return new FileFacts(SignatureState.NotChecked, null, StartupNotes.NetworkFile);
        }

        var notes = IsInTempFolder(path) ? StartupNotes.TempFolder : StartupNotes.None;
        try
        {
            if (File.GetAttributes(path).HasFlag(FileAttributes.Directory))
            {
                return new FileFacts(SignatureState.NotChecked, null, notes | StartupNotes.FileUnknown);
            }
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException or DriveNotFoundException)
        {
            return new FileFacts(SignatureState.NotChecked, null, notes | StartupNotes.FileMissing);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return new FileFacts(SignatureState.NotChecked, null, notes | StartupNotes.SignatureUnchecked);
        }

        var (state, signer) = FileSignature.Check(path);
        notes |= state switch
        {
            SignatureState.NotSigned => StartupNotes.NotSigned,
            SignatureState.Invalid => StartupNotes.InvalidSignature,
            SignatureState.NotChecked => StartupNotes.SignatureUnchecked,
            _ => StartupNotes.None
        };
        return new FileFacts(state, signer ?? GetCompanyName(path), notes);
    }

    private static string? GetCompanyName(string path)
    {
        try
        {
            string? name = FileVersionInfo.GetVersionInfo(path).CompanyName?.Trim();
            return string.IsNullOrEmpty(name) ? null : name;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    private static bool IsNetworkDrive(string path)
    {
        try
        {
            return Path.GetPathRoot(path) is { Length: > 0 } root && new DriveInfo(root).DriveType == DriveType.Network;
        }
        catch (ArgumentException)
        {
            return false;
        }
    }

    /// <summary>Finds a program given by name only: App Paths, then the Windows folders, then PATH.</summary>
    private static string? FindOnPath(string name)
    {
        if (name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
        {
            return null;
        }
        string file = Path.HasExtension(name) ? name : name + ".exe";
        foreach (var root in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            if (ReadDefaultValue(root, $@"{CurrentVersion}\App Paths\{file}") is { } path && Path.IsPathFullyQualified(path) &&
                !StartupCommand.IsNetworkPath(path) && File.Exists(path))
            {
                return path;
            }
        }

        var folders = new[] { Environment.SystemDirectory, Environment.GetFolderPath(Environment.SpecialFolder.Windows) }
            .Concat((Environment.GetEnvironmentVariable("PATH") ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries));
        return folders
            .Where(f => Path.IsPathFullyQualified(f) && !StartupCommand.IsNetworkPath(f))
            .Select(f => Path.Combine(f, file))
            .FirstOrDefault(File.Exists);
    }

    private string? FindComServer(string? classId)
    {
        if (!Guid.TryParse(classId, out var id))
        {
            return null;
        }
        string key = $@"Software\Classes\CLSID\{id:B}";
        foreach (var root in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            if (ReadDefaultValue(root, key + @"\InprocServer32") is { } library)
            {
                return Path.IsPathFullyQualified(library) ? library : FindOnPath(library);
            }
            if (ReadDefaultValue(root, key + @"\LocalServer32") is { } server)
            {
                return _command.Resolve(server).FilePath;
            }
        }
        return null;
    }

    private static string? ReadDefaultValue(RegistryKey root, string path)
    {
        try
        {
            using var key = root.OpenSubKey(path);
            string? value = (key?.GetValue(null) as string)?.Trim();
            if (string.IsNullOrEmpty(value))
            {
                return null;
            }
            // Quotes around the whole value, not around a program followed by arguments.
            return value.Length > 1 && value[0] == '"' && value.IndexOf('"', 1) == value.Length - 1 ? value[1..^1] : value;
        }
        catch (Exception ex) when (ex is SecurityException or UnauthorizedAccessException or IOException)
        {
            return null;
        }
    }

    private static string Join(string program, string arguments)
    {
        string quoted = program.Contains(' ') && !program.StartsWith('"') ? $"\"{program}\"" : program;
        return arguments.Length == 0 ? quoted : $"{quoted} {arguments}";
    }

    /// <summary>Records a failure instead of hiding it, and lets the other places be read.</summary>
    private bool Try(string location, Action read)
    {
        try
        {
            read();
            return true;
        }
        catch (Exception ex) when (ex is SecurityException or UnauthorizedAccessException or IOException or COMException
            or XmlException or InvalidOperationException or ArgumentException or InvalidCastException)
        {
            bool denied = ex is SecurityException or UnauthorizedAccessException;
            if (!_errors.Any(e => e.Location == location))
            {
                _errors.Add(new StartupReadError(location, denied, ex.Message));
            }
            return false;
        }
    }
}
