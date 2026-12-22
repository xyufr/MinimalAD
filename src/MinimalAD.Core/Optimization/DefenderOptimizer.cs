using System.ComponentModel;
using System.Diagnostics;
using System.Management;
using System.Security.Principal;
using System.Text;
using System.Text.Json;

namespace MinimalAD.Core.Optimization;

public sealed record DefenderOptimizationState(
    bool QuerySucceeded,
    int ScanAvgCpuLoadFactor,
    bool ThrottleForScheduledScanOnly,
    bool DisableCpuThrottleOnIdleScans,
    bool EnableLowCpuPriority,
    IReadOnlyList<string> ExcludedPaths,
    IReadOnlyList<string> ExcludedProcesses,
    int MatchedDevProcessCount,
    int TotalRecommendedDevProcesses,
    string? ErrorMessage,
    bool ExclusionsRequireAdmin = false)
{
    public bool IsCpuLimitOptimized =>
        QuerySucceeded &&
        ScanAvgCpuLoadFactor is > 0 and <= 5 &&
        !ThrottleForScheduledScanOnly &&
        !DisableCpuThrottleOnIdleScans &&
        EnableLowCpuPriority;

    public bool AreDevProcessesOptimized =>
        QuerySucceeded && !ExclusionsRequireAdmin && MatchedDevProcessCount >= TotalRecommendedDevProcesses;
}

public sealed record DefenderOptimizationActionResult(
    bool Success,
    string Message,
    DefenderOptimizationState UpdatedState);

/// <summary>
/// Manages official, documented Microsoft Defender performance tuning settings via WMI (read-only)
/// and official PowerShell cmdlets (Set-MpPreference / Add-MpPreference / Remove-MpPreference)
/// with standard Windows UAC elevation.
///
/// Keeps Microsoft Defender active for general OS protection while eliminating real-time I/O
/// bottlenecks during local Visual Studio, MSBuild, Roslyn, and .NET compilation/debugging.
/// </summary>
public static class DefenderOptimizer
{
    public static readonly string[] RecommendedDevProcesses =
    {
        "devenv.exe",
        "MSBuild.exe",
        "dotnet.exe",
        "VBCSCompiler.exe",
        "ServiceHub.RoslynCodeAnalysisService.exe",
        "vstest.console.exe",
        "testhost.exe"
    };

    public static DefenderOptimizationState QueryCurrentState()
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(
                @"root\Microsoft\Windows\Defender",
                "SELECT ScanAvgCPULoadFactor, ThrottleForScheduledScanOnly, DisableCpuThrottleOnIdleScans, EnableLowCpuPriority, ExclusionPath, ExclusionProcess FROM MSFT_MpPreference");

            foreach (ManagementObject obj in searcher.Get())
            {
                int cpuFactor = obj["ScanAvgCPULoadFactor"] is not null ? Convert.ToInt32(obj["ScanAvgCPULoadFactor"]) : 50;
                bool schedOnly = obj["ThrottleForScheduledScanOnly"] is bool b1 && b1;
                bool disableOnIdle = obj["DisableCpuThrottleOnIdleScans"] is bool b2 && b2;
                bool lowPriority = obj["EnableLowCpuPriority"] is bool b3 && b3;

                var rawPaths = obj["ExclusionPath"] as string[] ?? Array.Empty<string>();
                var rawProcs = obj["ExclusionProcess"] as string[] ?? Array.Empty<string>();

                return BuildStateFromRaw(cpuFactor, schedOnly, disableOnIdle, lowPriority, rawPaths, rawProcs);
            }

            return EmptyState("未找到 MSFT_MpPreference 实例。");
        }
        catch (Exception ex)
        {
            return EmptyState(ex.Message);
        }
    }

    public static DefenderOptimizationState BuildStateFromRaw(
        int cpuFactor,
        bool schedOnly,
        bool disableOnIdle,
        bool lowPriority,
        string[]? rawPaths,
        string[]? rawProcs)
    {
        var pathsArr = rawPaths ?? Array.Empty<string>();
        var procsArr = rawProcs ?? Array.Empty<string>();

        // Windows 11 hides Defender exclusions from non-admin callers by returning a 1-element string:
        // "N/A: Must be an administrator to view exclusions"
        bool redacted = pathsArr.Any(IsAdminRedactedPlaceholder) || procsArr.Any(IsAdminRedactedPlaceholder);
        var excludedPaths = redacted ? Array.Empty<string>() : pathsArr.Where(s => !string.IsNullOrWhiteSpace(s)).ToArray();
        var excludedProcs = redacted ? Array.Empty<string>() : procsArr.Where(s => !string.IsNullOrWhiteSpace(s)).ToArray();

        int matchedDevProcs = redacted
            ? 0
            : RecommendedDevProcesses.Count(rp =>
                excludedProcs.Any(ep => ep.Equals(rp, StringComparison.OrdinalIgnoreCase)));

        return new DefenderOptimizationState(
            QuerySucceeded: true,
            ScanAvgCpuLoadFactor: cpuFactor,
            ThrottleForScheduledScanOnly: schedOnly,
            DisableCpuThrottleOnIdleScans: disableOnIdle,
            EnableLowCpuPriority: lowPriority,
            ExcludedPaths: excludedPaths,
            ExcludedProcesses: excludedProcs,
            MatchedDevProcessCount: matchedDevProcs,
            TotalRecommendedDevProcesses: RecommendedDevProcesses.Length,
            ErrorMessage: null,
            ExclusionsRequireAdmin: redacted);
    }

    private static bool IsAdminRedactedPlaceholder(string? value)
    {
        if (string.IsNullOrWhiteSpace(value)) return false;
        return value.StartsWith("N/A:", StringComparison.OrdinalIgnoreCase) ||
               value.Contains("Must be an administrator", StringComparison.OrdinalIgnoreCase);
    }

    public static string BuildApplyScript(
        IEnumerable<string> trustedDevDirectories,
        bool includeDevExclusions,
        int targetCpuLoadPercent = 5)
    {
        int clampedCpu = Math.Clamp(targetCpuLoadPercent, 5, 100);
        var sb = new StringBuilder();
        sb.AppendLine("$ErrorActionPreference = 'Stop'");
        sb.AppendLine(
            $"Set-MpPreference -ScanAvgCPULoadFactor {clampedCpu} -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false -EnableLowCpuPriority $true");

        if (includeDevExclusions)
        {
            var validPaths = CollectEffectiveDevPaths(trustedDevDirectories);
            if (validPaths.Count > 0)
            {
                string quotedPaths = string.Join(", ", validPaths.Select(QuotePsSingle));
                sb.AppendLine($"Add-MpPreference -ExclusionPath @({quotedPaths})");
            }

            string quotedProcs = string.Join(", ", RecommendedDevProcesses.Select(QuotePsSingle));
            sb.AppendLine($"Add-MpPreference -ExclusionProcess @({quotedProcs})");
        }

        return sb.ToString();
    }

    public static string BuildRestoreDefaultsScript(IEnumerable<string> trustedDevDirectories)
    {
        var sb = new StringBuilder();
        sb.AppendLine("$ErrorActionPreference = 'SilentlyContinue'");
        sb.AppendLine(
            "Set-MpPreference -ScanAvgCPULoadFactor 50 -ThrottleForScheduledScanOnly $true -DisableCpuThrottleOnIdleScans $true -EnableLowCpuPriority $false");

        var validPaths = CollectEffectiveDevPaths(trustedDevDirectories);
        if (validPaths.Count > 0)
        {
            string quotedPaths = string.Join(", ", validPaths.Select(QuotePsSingle));
            sb.AppendLine($"Remove-MpPreference -ExclusionPath @({quotedPaths})");
        }

        string quotedProcs = string.Join(", ", RecommendedDevProcesses.Select(QuotePsSingle));
        sb.AppendLine($"Remove-MpPreference -ExclusionProcess @({quotedProcs})");

        return sb.ToString();
    }

    public static Task<DefenderOptimizationActionResult> ApplyOptimizationAsync(
        IEnumerable<string> trustedDevDirectories,
        bool includeDevExclusions,
        int targetCpuLoadPercent = 5,
        CancellationToken cancellationToken = default)
    {
        string script = BuildApplyScript(trustedDevDirectories, includeDevExclusions, targetCpuLoadPercent);
        string successLabel = includeDevExclusions
            ? $"已应用微软官方配置：Defender 扫描 CPU 上限 {Math.Clamp(targetCpuLoadPercent, 5, 100)}% + 已排除 Visual Studio / MSBuild / .NET 编译进程与可信开发目录。"
            : $"已应用微软官方配置：Defender 扫描 CPU 上限 {Math.Clamp(targetCpuLoadPercent, 5, 100)}%（含计划与手动扫描，低 CPU 优先级）。";

        return ExecuteElevatedPowerShellAsync(script, successLabel, cancellationToken);
    }

    public static Task<DefenderOptimizationActionResult> RestoreDefaultsAsync(
        IEnumerable<string> trustedDevDirectories,
        CancellationToken cancellationToken = default)
    {
        string script = BuildRestoreDefaultsScript(trustedDevDirectories);
        return ExecuteElevatedPowerShellAsync(
            script,
            "已恢复 Microsoft Defender 默认 CPU 策略并移除 MinimalAD 添加的开发排除项。",
            cancellationToken);
    }

    private static async Task<DefenderOptimizationActionResult> ExecuteElevatedPowerShellAsync(
        string scriptContent,
        string successMessage,
        CancellationToken ct)
    {
        string tempScript = Path.Combine(Path.GetTempPath(), $"minimalad-defender-opt-{Guid.NewGuid():N}.ps1");
        string tempStateJson = Path.Combine(Path.GetTempPath(), $"minimalad-defender-state-{Guid.NewGuid():N}.json");
        try
        {
            // Capture real post-apply Defender preferences while still elevated as Administrator
            // (Windows 11 redacts ExclusionPath/ExclusionProcess from non-admin WMI queries).
            string fullScript = scriptContent + Environment.NewLine +
                "try {" + Environment.NewLine +
                "  $p = Get-MpPreference" + Environment.NewLine +
                "  $state = [ordered]@{" + Environment.NewLine +
                "    ScanAvgCPULoadFactor = [int]$p.ScanAvgCPULoadFactor" + Environment.NewLine +
                "    ThrottleForScheduledScanOnly = [bool]$p.ThrottleForScheduledScanOnly" + Environment.NewLine +
                "    DisableCpuThrottleOnIdleScans = [bool]$p.DisableCpuThrottleOnIdleScans" + Environment.NewLine +
                "    EnableLowCpuPriority = [bool]$p.EnableLowCpuPriority" + Environment.NewLine +
                "    ExclusionPath = @($p.ExclusionPath | Where-Object { $_ })" + Environment.NewLine +
                "    ExclusionProcess = @($p.ExclusionProcess | Where-Object { $_ })" + Environment.NewLine +
                "  }" + Environment.NewLine +
                $"  $state | ConvertTo-Json -Depth 3 | Set-Content -Path {QuotePsSingle(tempStateJson)} -Encoding UTF8" + Environment.NewLine +
                "} catch {}" + Environment.NewLine;

            await File.WriteAllTextAsync(tempScript, fullScript, new UTF8Encoding(encoderShouldEmitUTF8Identifier: true), ct)
                .ConfigureAwait(false);

            bool alreadyAdmin = IsAdministrator();
            var psi = new ProcessStartInfo
            {
                FileName = "powershell.exe",
                Arguments = $"-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{tempScript}\"",
                UseShellExecute = !alreadyAdmin,
                CreateNoWindow = alreadyAdmin,
                WindowStyle = ProcessWindowStyle.Hidden
            };

            if (!alreadyAdmin)
            {
                psi.Verb = "runas";
            }

            using var proc = Process.Start(psi);
            if (proc is null)
            {
                return new DefenderOptimizationActionResult(false, "无法启动 PowerShell 执行配置。", QueryCurrentState());
            }

            await proc.WaitForExitAsync(ct).ConfigureAwait(false);
            var updated = TryReadElevatedStateJson(tempStateJson) ?? QueryCurrentState();

            if (proc.ExitCode == 0)
            {
                return new DefenderOptimizationActionResult(true, successMessage, updated);
            }

            return new DefenderOptimizationActionResult(
                false,
                $"配置命令返回退出码 {proc.ExitCode}（请确认已允许 UAC 管理员权限，且未被企业组策略锁定）。",
                updated);
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            return new DefenderOptimizationActionResult(false, "已取消 UAC 管理员授权，未修改 Defender 设置。", QueryCurrentState());
        }
        catch (Exception ex)
        {
            return new DefenderOptimizationActionResult(false, $"执行 Defender 调优失败: {ex.Message}", QueryCurrentState());
        }
        finally
        {
            try { if (File.Exists(tempScript)) File.Delete(tempScript); } catch { }
            try { if (File.Exists(tempStateJson)) File.Delete(tempStateJson); } catch { }
        }
    }

    private static DefenderOptimizationState? TryReadElevatedStateJson(string jsonPath)
    {
        try
        {
            if (!File.Exists(jsonPath)) return null;
            using var doc = JsonDocument.Parse(File.ReadAllText(jsonPath, Encoding.UTF8));
            var root = doc.RootElement;
            int cpuFactor = root.TryGetProperty("ScanAvgCPULoadFactor", out var cf) ? cf.GetInt32() : 50;
            bool schedOnly = root.TryGetProperty("ThrottleForScheduledScanOnly", out var so) && so.GetBoolean();
            bool disableIdle = root.TryGetProperty("DisableCpuThrottleOnIdleScans", out var di) && di.GetBoolean();
            bool lowPrio = root.TryGetProperty("EnableLowCpuPriority", out var lp) && lp.GetBoolean();
            string[] paths = ReadJsonStringArray(root, "ExclusionPath");
            string[] procs = ReadJsonStringArray(root, "ExclusionProcess");
            return BuildStateFromRaw(cpuFactor, schedOnly, disableIdle, lowPrio, paths, procs);
        }
        catch
        {
            return null;
        }
    }

    private static string[] ReadJsonStringArray(JsonElement root, string propName)
    {
        if (!root.TryGetProperty(propName, out var el)) return Array.Empty<string>();
        if (el.ValueKind == JsonValueKind.Array)
        {
            return el.EnumerateArray()
                .Where(x => x.ValueKind == JsonValueKind.String)
                .Select(x => x.GetString()!)
                .Where(s => !string.IsNullOrWhiteSpace(s))
                .ToArray();
        }
        if (el.ValueKind == JsonValueKind.String)
        {
            var s = el.GetString();
            return string.IsNullOrWhiteSpace(s) ? Array.Empty<string>() : new[] { s };
        }
        return Array.Empty<string>();
    }

    private static List<string> CollectEffectiveDevPaths(IEnumerable<string> trustedDevDirectories)
    {
        var set = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var raw in trustedDevDirectories)
        {
            if (!string.IsNullOrWhiteSpace(raw) && Directory.Exists(raw))
            {
                set.Add(Path.GetFullPath(raw).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar));
            }
        }

        var userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        if (!string.IsNullOrWhiteSpace(userProfile))
        {
            var nuget = Path.Combine(userProfile, ".nuget", "packages");
            if (Directory.Exists(nuget)) set.Add(nuget);
        }

        var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (!string.IsNullOrWhiteSpace(localAppData))
        {
            var vsLocal = Path.Combine(localAppData, "Microsoft", "VisualStudio");
            if (Directory.Exists(vsLocal)) set.Add(vsLocal);
        }

        return set.OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToList();
    }

    private static string QuotePsSingle(string value) => "'" + value.Replace("'", "''") + "'";

    private static bool IsAdministrator()
    {
        try
        {
            using var id = WindowsIdentity.GetCurrent();
            return new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch
        {
            return false;
        }
    }

    private static DefenderOptimizationState EmptyState(string error) => new(
        QuerySucceeded: false,
        ScanAvgCpuLoadFactor: -1,
        ThrottleForScheduledScanOnly: true,
        DisableCpuThrottleOnIdleScans: true,
        EnableLowCpuPriority: false,
        ExcludedPaths: Array.Empty<string>(),
        ExcludedProcesses: Array.Empty<string>(),
        MatchedDevProcessCount: 0,
        TotalRecommendedDevProcesses: RecommendedDevProcesses.Length,
        ErrorMessage: error);
}
