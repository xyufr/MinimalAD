using System.Text.RegularExpressions;

namespace MinimalAD.Core.Startup;

/// <param name="FilePath">Full path, whether or not the file exists; null when the command does not name one.</param>
/// <param name="RunsCommand">The command line itself holds the code or names it in a way that is not understood.</param>
public sealed record StartupTarget(string? FilePath, bool RunsCommand = false);

/// <summary>Works out which file a startup command runs.</summary>
/// <param name="fileExists">Whether a full path is an existing file.</param>
/// <param name="findOnPath">Finds a program given by name only, as Windows would; null when there is none.</param>
public sealed class StartupCommand(Func<string, bool> fileExists, Func<string, string?> findOnPath)
{
    private static readonly Regex ProgramPrefix = new(
        @"^.+?\.(?:exe|com|bat|cmd|scr|pif|ps1|vbs|vbe|js|jse|wsf|hta|msc|lnk)(?=\s|$)",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    private static readonly Regex ScriptArgument = new(
        "\"(?<path>[^\"]+\\.(?:bat|cmd|ps1|vbs|vbe|js|jse|wsf|hta))\"|(?<path>[^\\s\"]+\\.(?:bat|cmd|ps1|vbs|vbe|js|jse|wsf|hta))(?=[\\s\"]|$)",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    private static readonly HashSet<string> ScriptHosts = new(StringComparer.OrdinalIgnoreCase)
    {
        "cmd.exe", "powershell.exe", "pwsh.exe", "wscript.exe", "cscript.exe", "mshta.exe"
    };

    private static readonly HashSet<string> LibraryHosts = new(StringComparer.OrdinalIgnoreCase)
    {
        "rundll32.exe", "regsvr32.exe"
    };

    /// <summary>Resolves a command line as stored in a Run key.</summary>
    public StartupTarget Resolve(string command)
    {
        var (program, arguments) = Split(Environment.ExpandEnvironmentVariables(command));
        return Resolve(program, arguments);
    }

    /// <summary>Resolves a program whose arguments are stored separately, as in shortcuts and tasks.</summary>
    public StartupTarget Resolve(string program, string? arguments)
    {
        string? path = Locate(Environment.ExpandEnvironmentVariables(program).Trim().Trim('"'));
        if (path is null)
        {
            return new StartupTarget(null);
        }

        string name = Path.GetFileName(path);
        arguments = Environment.ExpandEnvironmentVariables(arguments ?? "");
        if (ScriptHosts.Contains(name))
        {
            // Only a script given by its full path is certain; anything else is left for the user to read.
            var matches = ScriptArgument.Matches(arguments);
            return matches.Count == 1 && Path.IsPathFullyQualified(matches[0].Groups["path"].Value)
                ? new StartupTarget(Normalize(matches[0].Groups["path"].Value), RunsCommand: true)
                : new StartupTarget(path, RunsCommand: true);
        }
        if (LibraryHosts.Contains(name))
        {
            string? library = FindLibrary(arguments);
            return library is null ? new StartupTarget(path, RunsCommand: true) : new StartupTarget(library);
        }
        return new StartupTarget(path);
    }

    /// <summary>
    /// Separates the program from its arguments. An unquoted path with spaces is ambiguous, so like Windows this
    /// takes the shortest part that is an existing file.
    /// </summary>
    public (string Program, string Arguments) Split(string command)
    {
        command = command.Trim();
        if (command.StartsWith('"'))
        {
            int end = command.IndexOf('"', 1);
            return end < 0 ? (command[1..], "") : (command[1..end], command[(end + 1)..].Trim());
        }

        for (int end = command.IndexOf(' '); ; end = command.IndexOf(' ', end + 1))
        {
            string candidate = end < 0 ? command : command[..end];
            if (Path.IsPathFullyQualified(candidate) && !IsNetworkPath(candidate) &&
                (fileExists(candidate) || (!Path.HasExtension(candidate) && fileExists(candidate + ".exe"))))
            {
                return (candidate, command[candidate.Length..].Trim());
            }
            if (end < 0)
            {
                break;
            }
        }

        // Nothing exists: go by the file extension, so a missing program still shows its path.
        var match = ProgramPrefix.Match(command);
        int length = match.Success ? match.Length : command.IndexOf(' ');
        return length < 0 ? (command, "") : (command[..length], command[length..].Trim());
    }

    /// <summary>
    /// True for a path on another computer. Opening one could stall the scan and would sign in to that computer.
    /// </summary>
    public static bool IsNetworkPath(string path)
    {
        path = path.Replace('/', '\\');
        if (path.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        return path.StartsWith(@"\\", StringComparison.Ordinal) &&
               !path.StartsWith(@"\\?\", StringComparison.Ordinal) &&
               !path.StartsWith(@"\\.\", StringComparison.Ordinal);
    }

    private string? Locate(string program)
    {
        if (program.Length == 0)
        {
            return null;
        }
        if (IsNetworkPath(program))
        {
            return program;
        }
        if (Path.IsPathFullyQualified(program))
        {
            string? path = Normalize(program);
            return path is not null && !Path.HasExtension(path) && !fileExists(path) && fileExists(path + ".exe")
                ? path + ".exe"
                : path;
        }
        // A relative path depends on a working folder that is not known here.
        return program.IndexOfAny(['\\', '/', ':']) >= 0 ? null : findOnPath(program);
    }

    /// <summary>The library in "rundll32 library,function" or "regsvr32 /s library".</summary>
    private string? FindLibrary(string arguments)
    {
        arguments = arguments.Trim();
        while (arguments.StartsWith('/') || arguments.StartsWith('-'))
        {
            int space = arguments.IndexOf(' ');
            if (space < 0)
            {
                return null;
            }
            arguments = arguments[space..].TrimStart();
        }

        string library;
        if (arguments.StartsWith('"'))
        {
            int end = arguments.IndexOf('"', 1);
            library = end < 0 ? arguments[1..] : arguments[1..end];
            // The quotes may include the function name.
            int comma = library.LastIndexOf(',');
            library = comma < 0 ? library : library[..comma];
        }
        else
        {
            int comma = arguments.IndexOf(',');
            int end = comma >= 0 ? comma : arguments.IndexOf(' ');
            library = end < 0 ? arguments : arguments[..end];
        }

        library = library.Trim();
        // Rejects tricks such as "javascript:...", which are code and not a file.
        if (library.Length == 0 || (library.Contains(':') && !Path.IsPathFullyQualified(library)))
        {
            return null;
        }
        return Locate(Path.HasExtension(library) ? library : library + ".dll");
    }

    private static string? Normalize(string path)
    {
        try
        {
            // Also turns short names such as RUNNER~1 into the real ones.
            return IsNetworkPath(path) ? path : Path.GetFullPath(path);
        }
        catch (Exception ex) when (ex is ArgumentException or IOException or NotSupportedException)
        {
            return null;
        }
    }
}
