using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security;
using MinimalAD.Core.Startup;

namespace MinimalAD.UI.Services;

public enum StartupSwitchResult
{
    Done,
    Cancelled,
    NotFound,
    Failed
}

/// <summary>Turns startup items on or off, asking for administrator approval only when Windows requires it.</summary>
public static class StartupSwitcher
{
    private const int AccessDenied = 5;
    private const int ErrorCancelled = 1223;

    public static Task<StartupSwitchResult> SetAsync(StartupSwitch item, bool enabled) => Task.Run(() =>
    {
        int code = Apply(item, enabled);
        if (code == AccessDenied && !item.IsPerUser)
        {
            code = ApplyElevated(item, enabled);
        }
        return code switch
        {
            0 => StartupSwitchResult.Done,
            2 => StartupSwitchResult.NotFound,
            ErrorCancelled => StartupSwitchResult.Cancelled,
            _ => StartupSwitchResult.Failed
        };
    });

    /// <summary>Runs in the elevated copy of the program. Returns its exit code.</summary>
    public static int RunHelper(string[] args) =>
        StartupSwitch.FromArguments(args) is { } request && !request.Switch.IsPerUser
            ? Apply(request.Switch, request.Enabled)
            : 87; // ERROR_INVALID_PARAMETER

    private static int Apply(StartupSwitch item, bool enabled)
    {
        try
        {
            item.Set(enabled);
            return 0;
        }
        catch (Exception ex) when (ex is UnauthorizedAccessException or SecurityException)
        {
            return AccessDenied;
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            return 2;
        }
        catch (Exception ex) when (ex is IOException or COMException or InvalidOperationException or ArgumentException)
        {
            return 1;
        }
    }

    private static int ApplyElevated(StartupSwitch item, bool enabled)
    {
        try
        {
            var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = true, Verb = "runas" };
            foreach (string argument in item.ToArguments(enabled))
            {
                start.ArgumentList.Add(argument);
            }
            using var helper = Process.Start(start);
            if (helper is null)
            {
                return 1;
            }
            helper.WaitForExit();
            return helper.ExitCode;
        }
        catch (Win32Exception ex)
        {
            return ex.NativeErrorCode == ErrorCancelled ? ErrorCancelled : 1;
        }
    }
}
