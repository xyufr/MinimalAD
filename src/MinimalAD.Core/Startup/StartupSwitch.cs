using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32;

namespace MinimalAD.Core.Startup;

public enum StartupSwitchKind
{
    UserRun,
    UserRun32,
    UserFolder,
    MachineRun,
    MachineRun32,
    MachineFolder,
    Task
}

/// <summary>
/// Turns a startup item on or off the way Task Manager and Task Scheduler do. The item itself is never removed.
/// </summary>
/// <param name="Name">Registry value name, file name in the startup folder, or full task path.</param>
public sealed record StartupSwitch(StartupSwitchKind Kind, string Name)
{
    public const string Argument = "--startup-switch";
    public const string ApprovedPath = @"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\";

    /// <summary>Settings of the current user. These must not be changed from an elevated process, which may run as someone else.</summary>
    public bool IsPerUser => Kind is StartupSwitchKind.UserRun or StartupSwitchKind.UserRun32 or StartupSwitchKind.UserFolder;

    /// <summary>
    /// Changes the setting and checks that Windows kept it. Throws <see cref="UnauthorizedAccessException"/> or
    /// <see cref="System.Security.SecurityException"/> when administrator rights are needed.
    /// </summary>
    public void Set(bool enabled)
    {
        if (Kind == StartupSwitchKind.Task)
        {
            SetTask(enabled);
            return;
        }
        string name = Kind switch
        {
            StartupSwitchKind.UserRun or StartupSwitchKind.MachineRun => "Run",
            StartupSwitchKind.UserRun32 or StartupSwitchKind.MachineRun32 => "Run32",
            _ => "StartupFolder"
        };
        using var key = (IsPerUser ? Registry.CurrentUser : Registry.LocalMachine).CreateSubKey(ApprovedPath + name);
        WriteApproval(key, Name, enabled);
    }

    public static void WriteApproval(RegistryKey key, string name, bool enabled)
    {
        key.SetValue(name, CreateApproval(key.GetValue(name), enabled, DateTime.UtcNow), RegistryValueKind.Binary);
        if (StartupInventory.ParseApproval(key.GetValue(name)) != (enabled ? StartupState.Enabled : StartupState.Disabled))
        {
            throw new IOException("Windows did not keep the setting.");
        }
    }

    /// <summary>The first byte is 2 (on) or 3 (off), sometimes with other bits, which are kept. Off is followed by the time.</summary>
    public static byte[] CreateApproval(object? previous, bool enabled, DateTime utcNow)
    {
        int first = previous is byte[] { Length: > 0 } old ? old[0] : 2;
        var data = new byte[12];
        data[0] = (byte)(enabled ? first & ~1 : first | 1);
        if (!enabled)
        {
            BitConverter.TryWriteBytes(data.AsSpan(4), utcNow.ToFileTimeUtc());
        }
        return data;
    }

    private void SetTask(bool enabled)
    {
        dynamic service = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service", throwOnError: true)!)!;
        try
        {
            service.Connect();
            dynamic folder = service.GetFolder(@"\");
            folder.GetTask(Name).Enabled = enabled;
            if ((bool)folder.GetTask(Name).Enabled != enabled)
            {
                throw new IOException("Windows did not keep the setting.");
            }
        }
        finally
        {
            Marshal.FinalReleaseComObject(service);
        }
    }

    /// <summary>
    /// Arguments for the elevated helper. The name is encoded, because anyone can choose it and it must not be
    /// mistaken for another option.
    /// </summary>
    public string[] ToArguments(bool enabled) =>
        [Argument, Kind.ToString(), Convert.ToBase64String(Encoding.UTF8.GetBytes(Name)), enabled ? "on" : "off"];

    public static (StartupSwitch Switch, bool Enabled)? FromArguments(string[] args)
    {
        if (args.Length != 4 || args[0] != Argument || args[3] is not ("on" or "off") ||
            !Enum.TryParse(args[1], out StartupSwitchKind kind) || !Enum.IsDefined(kind))
        {
            return null;
        }
        try
        {
            string name = Encoding.UTF8.GetString(Convert.FromBase64String(args[2]));
            return name.Length == 0 ? null : (new StartupSwitch(kind, name), args[3] == "on");
        }
        catch (FormatException)
        {
            return null;
        }
    }
}
