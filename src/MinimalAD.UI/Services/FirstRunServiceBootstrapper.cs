using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Principal;
using Microsoft.Win32;
using MinimalAD.Core.Cleanup;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Startup;
using MinimalAD.UI.Localization;

namespace MinimalAD.UI.Services;

public sealed record BootstrapOutcome(
    bool ShouldExitApplication,
    int ExitCode,
    bool PerformedFirstRunInstall,
    string StatusMessage);

/// <summary>
/// Handles first-run automatic installation and Windows Service registration when MinimalAD.exe is launched.
/// On first run, if MinimalADService is not yet registered, elevates via UAC, deploys the embedded
/// MinimalAD.Service payload to C:\Program Files\MinimalAD, registers and starts MinimalADService,
/// configures tray startup & Add/Remove Programs uninstall entry, and seamlessly launches the UI.
/// </summary>
public static class FirstRunServiceBootstrapper
{
    public const string DefaultInstallDir = @"C:\Program Files\MinimalAD";
    private const string UninstallRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD";
    private const string RunRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValueName = "MinimalADTray";
    private const string EmbeddedServiceResourceName = "MinimalAD.UI.EmbeddedPayloads.service-payload.zip";

    public static bool HasEmbeddedServicePayload =>
        Assembly.GetExecutingAssembly().GetManifestResourceInfo(EmbeddedServiceResourceName) is not null;

    public static bool IsAdministrator()
    {
        try
        {
            using var identity = WindowsIdentity.GetCurrent();
            var principal = new WindowsPrincipal(identity);
            return principal.IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch
        {
            return false;
        }
    }

    public static bool IsServiceInstalled()
    {
        var (exitCode, _) = RunSc($"query \"{PipeConstants.ServiceName}\"");
        // sc.exe query returns 0 if service exists, 1060 if it does not exist
        return exitCode == 0;
    }

    public static bool IsServiceRunning()
    {
        var (exitCode, output) = RunSc($"query \"{PipeConstants.ServiceName}\"");
        return exitCode == 0 && output.Contains("RUNNING", StringComparison.OrdinalIgnoreCase);
    }

    public static BootstrapOutcome HandleStartup(string[] args)
    {
        // Checked first and matched exactly, because the other options are found anywhere in the arguments.
        if (args.Length > 0 && args[0] == StartupSwitch.Argument)
        {
            return new BootstrapOutcome(true, StartupSwitcher.RunHelper(args), false, "");
        }
        if (args.Length > 0 && args[0] == CleanupRequest.Argument)
        {
            return new BootstrapOutcome(true, SystemCleaner.RunHelper(args), false, "");
        }

        bool silent = args.Any(a => a.Equals("--silent", StringComparison.OrdinalIgnoreCase));
        bool noAutoInstall = args.Any(a => a.Equals("--no-auto-install", StringComparison.OrdinalIgnoreCase));
        string installDir = GetArgValue(args, "--install-dir") ?? DefaultInstallDir;

        // 1. CLI status / self-check mode (non-GUI)
        if (args.Any(a => a.Equals("--check-service", StringComparison.OrdinalIgnoreCase)))
        {
            bool installed = IsServiceInstalled();
            bool running = installed && IsServiceRunning();
            return new BootstrapOutcome(
                ShouldExitApplication: true,
                ExitCode: 0,
                PerformedFirstRunInstall: false,
                StatusMessage: $"MinimalAD.exe ready | EmbeddedServicePayload={HasEmbeddedServicePayload} | ServiceInstalled={installed} | ServiceRunning={running}");
        }

        // 2. Explicit uninstall mode (invoked from Windows Settings -> Installed Apps or CLI)
        if (args.Any(a => a.Equals("--uninstall", StringComparison.OrdinalIgnoreCase)))
        {
            bool purgeData = args.Any(a => a.Equals("--purge-data", StringComparison.OrdinalIgnoreCase));
            if (!IsAdministrator())
            {
                string elevatedArgs = $"--uninstall --install-dir \"{installDir}\"" +
                                      (purgeData ? " --purge-data" : "") +
                                      (silent ? " --silent" : "");
                int rc = ElevateSelfAndWait(elevatedArgs);
                return new BootstrapOutcome(true, rc, false, rc == 0 ? "卸载完成。" : "卸载未完成或用户取消了管理员授权。");
            }

            int uninstallRc = UninstallEverything(installDir, purgeData);
            if (!silent)
            {
                System.Windows.MessageBox.Show(
                    uninstallRc == 0
                        ? "MinimalAD 已完成卸载，Windows 服务、开机启动项及程序文件已清理。"
                        : $"MinimalAD 卸载过程中出现错误（代码 {uninstallRc}）。",
                    "MinimalAD 卸载",
                    System.Windows.MessageBoxButton.OK,
                    uninstallRc == 0 ? System.Windows.MessageBoxImage.Information : System.Windows.MessageBoxImage.Warning);
            }
            return new BootstrapOutcome(true, uninstallRc, false, "Uninstall completed.");
        }

        // 3. Elevated worker mode: perform installation & Windows Service registration and exit
        if (args.Any(a => a.Equals("--install-service-only", StringComparison.OrdinalIgnoreCase)))
        {
            if (!IsAdministrator())
            {
                return new BootstrapOutcome(true, 5, false, "需要管理员权限以安装并注册 Windows Service。");
            }

            var (ok, msg) = InstallAndRegisterService(installDir);
            return new BootstrapOutcome(true, ok ? 0 : 1, ok, msg);
        }

        // Started by the previous version, which exits once the administrator prompt is accepted
        if (args.Any(a => a.Equals("--update", StringComparison.OrdinalIgnoreCase)))
        {
            if (!IsAdministrator())
            {
                return new BootstrapOutcome(true, 5, false, "需要管理员权限以安装并注册 Windows Service。");
            }

            WaitForExit(GetArgValue(args, "--wait-pid"));
            var (ok, msg) = InstallAndRegisterService(installDir);
            if (!ok)
            {
                System.Windows.MessageBox.Show(LocalizationManager.Format("UpdateFailedFmt", msg), "MinimalAD",
                    System.Windows.MessageBoxButton.OK, System.Windows.MessageBoxImage.Warning);
            }
            StartUnelevated(Path.Combine(installDir, "MinimalAD.exe"));
            return new BootstrapOutcome(true, ok ? 0 : 1, ok, msg);
        }

        // 4. Normal startup: First-Run automatic Windows Service installation & registration
        if (noAutoInstall || IsServiceInstalled())
        {
            return new BootstrapOutcome(false, 0, false, "MinimalADService 已注册。");
        }

        // First run detected: service is not registered yet
        if (IsAdministrator())
        {
            var (ok, msg) = InstallAndRegisterService(installDir);
            return new BootstrapOutcome(false, 0, ok, msg);
        }

        // Request UAC elevation once to install and register MinimalADService
        int elevatedExit = ElevateSelfAndWait($"--install-service-only --install-dir \"{installDir}\"");
        if (elevatedExit == 0)
        {
            // Give the newly started service a brief moment to bind its Named Pipe
            Thread.Sleep(600);
            return new BootstrapOutcome(false, 0, true, "首次运行已自动安装并启动 MinimalADService Windows 服务。");
        }

        if (elevatedExit == 1223)
        {
            return new BootstrapOutcome(false, 0, false, "已取消管理员授权，MinimalAD 将以本地独立模式运行（未安装后台服务）。");
        }

        return new BootstrapOutcome(false, 0, false, $"首次自动安装服务返回代码 {elevatedExit}，已回退到本地独立模式。");
    }

    public static (bool Success, string Message) InstallAndRegisterService(string installDir = DefaultInstallDir)
    {
        try
        {
            string serviceDir = Path.Combine(installDir, "service");
            string installedExePath = Path.Combine(installDir, "MinimalAD.exe");
            Directory.CreateDirectory(installDir);
            Directory.CreateDirectory(serviceDir);

            // Stop any prior service before updating binaries
            RunSc($"stop \"{PipeConstants.ServiceName}\"");
            WaitForServiceStop();

            // 1. Deploy MinimalAD.Service payload (prefer embedded zip in single-file MinimalAD.exe, else local sibling directory)
            if (!TryExtractEmbeddedServicePayload(serviceDir))
            {
                string? siblingServiceDir = FindSiblingServiceDirectory();
                if (siblingServiceDir is null)
                {
                    return (false, "未找到 MinimalAD.Service 部署载荷（嵌入式资源或同级 service 目录均缺失）。");
                }
                CopyDirectory(siblingServiceDir, serviceDir);
            }

            string serviceExePath = Path.Combine(serviceDir, "MinimalAD.Service.exe");
            if (!File.Exists(serviceExePath))
            {
                return (false, $"部署失败：未找到 {serviceExePath}");
            }

            // 2. Copy current MinimalAD.exe to installDir (if not already running from there)
            string? currentExe = Environment.ProcessPath;
            if (!string.IsNullOrWhiteSpace(currentExe) &&
                File.Exists(currentExe) &&
                !Path.GetFullPath(currentExe).Equals(Path.GetFullPath(installedExePath), StringComparison.OrdinalIgnoreCase))
            {
                File.Copy(currentExe, installedExePath, overwrite: true);
            }

            // 3. Seed base ClamAV-compatible signatures to ProgramData\MinimalAD\signatures
            string sigSrc = Path.Combine(serviceDir, "signatures");
            string sigDst = MinimalAdPaths.GetSignaturesDir();
            if (Directory.Exists(sigSrc))
            {
                Directory.CreateDirectory(sigDst);
                foreach (var file in Directory.GetFiles(sigSrc))
                {
                    string dest = Path.Combine(sigDst, Path.GetFileName(file));
                    if (!File.Exists(dest))
                    {
                        File.Copy(file, dest, overwrite: false);
                    }
                }
            }

            // 4. Register Windows Service (auto-start + crash recovery)
            RunSc($"delete \"{PipeConstants.ServiceName}\"");
            Thread.Sleep(300);

            var (createCode, createOut) = RunSc(
                $"create \"{PipeConstants.ServiceName}\" binPath= \"\\\"{serviceExePath}\\\"\" start= auto DisplayName= \"{PipeConstants.ServiceDisplayName}\"");
            if (createCode != 0)
            {
                return (false, $"注册 Windows Service 失败 (sc.exe 退出码 {createCode}): {createOut}");
            }

            RunSc($"description \"{PipeConstants.ServiceName}\" \"Lightweight .NET 8 antivirus service optimized for Visual Studio, MSBuild, and .NET developers.\"");
            RunSc($"failure \"{PipeConstants.ServiceName}\" reset= 86400 actions= restart/5000/restart/15000/none/0");

            var (startCode, startOut) = RunSc($"start \"{PipeConstants.ServiceName}\"");
            if (startCode != 0 && startCode != 1056) // 1056 = already running
            {
                return (false, $"服务已注册但启动失败 (退出码 {startCode}): {startOut}");
            }

            // 5. Register Tray Auto-Start & Add/Remove Programs Uninstall entry
            string exeForReg = File.Exists(installedExePath) ? installedExePath : (currentExe ?? installedExePath);
            using (var runKey = Registry.LocalMachine.OpenSubKey(RunRegPath, writable: true))
            {
                runKey?.SetValue(RunValueName, $"\"{exeForReg}\" --minimized", RegistryValueKind.String);
            }

            long sizeKb = Math.Max(1, CalculateDirectorySizeBytes(installDir) / 1024);
            using (var arpKey = Registry.LocalMachine.CreateSubKey(UninstallRegPath))
            {
                arpKey.SetValue("DisplayName", "MinimalAD Lightweight Antivirus");
                arpKey.SetValue("DisplayVersion", Assembly.GetExecutingAssembly().GetName().Version!.ToString(3));
                arpKey.SetValue("Publisher", "MinimalAD Project");
                arpKey.SetValue("InstallLocation", installDir);
                arpKey.SetValue("DisplayIcon", exeForReg);
                arpKey.SetValue("UninstallString", $"\"{exeForReg}\" --uninstall --install-dir \"{installDir}\"");
                arpKey.SetValue("EstimatedSize", (int)sizeKb, RegistryValueKind.DWord);
                arpKey.SetValue("NoModify", 1, RegistryValueKind.DWord);
                arpKey.SetValue("NoRepair", 1, RegistryValueKind.DWord);
            }

            return (true, $"已成功安装到 {installDir} 并启动 {PipeConstants.ServiceName} 服务。");
        }
        catch (Exception ex)
        {
            // Do not leave the previous version's service stopped.
            RunSc($"start \"{PipeConstants.ServiceName}\"");
            return (false, $"安装异常: {ex.Message}");
        }
    }

    public static int UninstallEverything(string installDir, bool purgeData)
    {
        try
        {
            int currentPid = Environment.ProcessId;
            foreach (var name in new[] { "MinimalAD", "MinimalAD.UI", "MinimalAD.Service" })
            {
                foreach (var p in Process.GetProcessesByName(name))
                {
                    if (p.Id == currentPid) continue;
                    try
                    {
                        p.Kill(entireProcessTree: true);
                        p.WaitForExit(3000);
                    }
                    catch { }
                }
            }

            RunSc($"stop \"{PipeConstants.ServiceName}\"");
            Thread.Sleep(600);
            RunSc($"delete \"{PipeConstants.ServiceName}\"");

            using (var runKey = Registry.LocalMachine.OpenSubKey(RunRegPath, writable: true))
            {
                runKey?.DeleteValue(RunValueName, throwOnMissingValue: false);
            }
            using (var userRunKey = Registry.CurrentUser.OpenSubKey(RunRegPath, writable: true))
            {
                userRunKey?.DeleteValue("MinimalADMonitor", throwOnMissingValue: false);
            }
            Registry.LocalMachine.DeleteSubKeyTree(UninstallRegPath, throwOnMissingSubKey: false);
            Registry.CurrentUser.DeleteSubKeyTree(Themes.ThemeManager.SettingsRegPath, throwOnMissingSubKey: false);

            TryDeleteDirectory(Path.Combine(installDir, "service"));
            TryDeleteDirectory(Path.Combine(installDir, "clamav"));

            if (purgeData)
            {
                TryDeleteDirectory(MinimalAdPaths.GetDefaultDataRoot());
            }

            string currentExe = Environment.ProcessPath ?? string.Empty;
            if (currentExe.StartsWith(installDir, StringComparison.OrdinalIgnoreCase))
            {
                Process.Start(new ProcessStartInfo
                {
                    FileName = "cmd.exe",
                    Arguments = $"/C ping 127.0.0.1 -n 3 > nul & rd /S /Q \"{installDir}\"",
                    CreateNoWindow = true,
                    UseShellExecute = false
                });
            }
            else
            {
                TryDeleteDirectory(installDir);
            }

            return 0;
        }
        catch
        {
            return 1;
        }
    }

    public static bool TryExtractEmbeddedServicePayload(string targetServiceDir)
    {
        using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(EmbeddedServiceResourceName);
        if (stream is null)
        {
            return false;
        }

        Directory.CreateDirectory(targetServiceDir);
        using var archive = new ZipArchive(stream, ZipArchiveMode.Read, leaveOpen: false);
        archive.ExtractToDirectory(targetServiceDir, overwriteFiles: true);
        return true;
    }

    private static string? FindSiblingServiceDirectory()
    {
        string baseDir = AppContext.BaseDirectory;
        var candidates = new[]
        {
            Path.Combine(baseDir, "service"),
            Path.GetFullPath(Path.Combine(baseDir, "..", "service")),
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "..", "..", "MinimalAD.Service", "bin", "Release", "net8.0-windows7.0", "win-x64")),
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "..", "..", "MinimalAD.Service", "bin", "Debug", "net8.0-windows7.0", "win-x64"))
        };

        foreach (var dir in candidates)
        {
            if (Directory.Exists(dir) && File.Exists(Path.Combine(dir, "MinimalAD.Service.exe")))
            {
                return dir;
            }
        }
        return null;
    }

    /// <summary>The service's files stay locked until it has really stopped.</summary>
    private static void WaitForServiceStop()
    {
        for (int i = 0; i < 60; i++)
        {
            var (exitCode, output) = RunSc($"query \"{PipeConstants.ServiceName}\"");
            if (exitCode != 0 || output.Contains("STOPPED", StringComparison.OrdinalIgnoreCase))
            {
                break;
            }
            Thread.Sleep(250);
        }
        // The process ends slightly after the service reports that it stopped.
        Thread.Sleep(500);
    }

    /// <summary>Waits for the program that started the update, whose file is about to be replaced.</summary>
    private static void WaitForExit(string? processId)
    {
        try
        {
            if (int.TryParse(processId, out int id))
            {
                using var process = Process.GetProcessById(id);
                process.WaitForExit(30_000);
            }
        }
        catch (ArgumentException)
        {
            // Already gone.
        }
    }

    /// <summary>Explorer starts the program with the user's normal rights instead of this process's.</summary>
    private static void StartUnelevated(string exe)
    {
        if (File.Exists(exe))
        {
            Process.Start("explorer.exe", $"\"{exe}\"")?.Dispose();
        }
    }

    private static int ElevateSelfAndWait(string arguments)
    {
        try
        {
            string exe = Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "MinimalAD.exe");
            using var proc = Process.Start(new ProcessStartInfo
            {
                FileName = exe,
                Arguments = arguments,
                UseShellExecute = true,
                Verb = "runas"
            });

            if (proc is null)
            {
                return -1;
            }

            proc.WaitForExit();
            return proc.ExitCode;
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            // ERROR_CANCELLED: user declined UAC prompt
            return 1223;
        }
        catch
        {
            return -1;
        }
    }

    private static (int ExitCode, string Output) RunSc(string arguments)
    {
        try
        {
            using var proc = Process.Start(new ProcessStartInfo
            {
                FileName = "sc.exe",
                Arguments = arguments,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true
            });
            if (proc is null) return (-1, string.Empty);

            string output = proc.StandardOutput.ReadToEnd() + "\n" + proc.StandardError.ReadToEnd();
            proc.WaitForExit(15_000);
            return (proc.ExitCode, output.Trim());
        }
        catch (Exception ex)
        {
            return (-1, ex.Message);
        }
    }

    private static string? GetArgValue(string[] args, string name)
    {
        for (int i = 0; i < args.Length - 1; i++)
        {
            if (args[i].Equals(name, StringComparison.OrdinalIgnoreCase))
            {
                return args[i + 1];
            }
        }
        return null;
    }

    private static void CopyDirectory(string sourceDir, string destDir)
    {
        Directory.CreateDirectory(destDir);
        foreach (var file in Directory.GetFiles(sourceDir))
        {
            File.Copy(file, Path.Combine(destDir, Path.GetFileName(file)), overwrite: true);
        }
        foreach (var subDir in Directory.GetDirectories(sourceDir))
        {
            CopyDirectory(subDir, Path.Combine(destDir, Path.GetFileName(subDir)));
        }
    }

    private static long CalculateDirectorySizeBytes(string dir)
    {
        if (!Directory.Exists(dir)) return 0;
        return Directory.EnumerateFiles(dir, "*", SearchOption.AllDirectories)
            .Sum(f => new FileInfo(f).Length);
    }

    private static void TryDeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch { }
    }
}
