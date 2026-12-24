using System.Diagnostics;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using Microsoft.Win32;
using MinimalAD.Core.Caching;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Performance;
using MinimalAD.Core.Protection;
using MinimalAD.Core.SecurityCenter;

namespace MinimalAD.Installer;

internal static class Program
{
    private const string DefaultInstallDir = @"C:\Program Files\MinimalAD";
    private const string UninstallRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD";
    private const string RunRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValueName = "MinimalADTray";

    public static async Task<int> Main(string[] args)
    {
        Console.OutputEncoding = Encoding.UTF8;
        if (args.Length == 0)
        {
            PrintUsage();
            return 0;
        }

        string command = args[0].Trim().ToLowerInvariant();
        return command switch
        {
            "install" => Install(args),
            "uninstall" => Uninstall(args),
            "audit" => AuditWsc(),
            "benchmark" => await RunBenchmarkAsync(args),
            "perf-benchmark" => await RunPerfMonitorBenchmarkAsync(args),
            "eicar-test" => await RunEicarSelfTestAsync(),
            _ => PrintUnknown(command)
        };
    }

    private static int PrintUnknown(string cmd)
    {
        Console.Error.WriteLine($"Unknown command: {cmd}");
        PrintUsage();
        return 1;
    }

    private static void PrintUsage()
    {
        Console.WriteLine("""
            MinimalAD Setup & Acceptance Utility (v1.0.10)
            Usage:
              MinimalAD.Setup.exe install [--source <publishDir>] [--install-dir <targetDir>]
              MinimalAD.Setup.exe uninstall [--install-dir <targetDir>] [--purge-data]
              MinimalAD.Setup.exe audit          Inspect Windows Security Center & Microsoft Defender (read-only)
              MinimalAD.Setup.exe benchmark      Measure idle CPU, RAM, disk footprint, cache & dev-filter speedup
              MinimalAD.Setup.exe perf-benchmark [--seconds <N>] [--out <jsonPath>]  Measure Performance Monitor overhead, accuracy & stability
              MinimalAD.Setup.exe eicar-test     Verify EICAR detection (in-memory stream + signature DB)
            """);
    }

    private static bool IsAdministrator()
    {
        using var identity = WindowsIdentity.GetCurrent();
        var principal = new WindowsPrincipal(identity);
        return principal.IsInRole(WindowsBuiltInRole.Administrator);
    }

    private static string? GetArgValue(string[] args, string name)
    {
        for (int i = 1; i < args.Length - 1; i++)
        {
            if (args[i].Equals(name, StringComparison.OrdinalIgnoreCase))
            {
                return args[i + 1];
            }
        }
        return null;
    }

    private static int Install(string[] args)
    {
        if (!IsAdministrator())
        {
            Console.Error.WriteLine("[ERROR] Installing MinimalAD Windows Service requires Administrator privileges.");
            return 5;
        }

        string sourceDir = GetArgValue(args, "--source") ?? AppContext.BaseDirectory;
        string installDir = GetArgValue(args, "--install-dir") ?? DefaultInstallDir;
        string serviceSrc = Path.Combine(sourceDir, "service");
        string uiSrc = Path.Combine(sourceDir, "ui");

        if (!Directory.Exists(serviceSrc) || !Directory.Exists(uiSrc))
        {
            Console.Error.WriteLine($"[ERROR] Expected 'service' and 'ui' publish folders under: {sourceDir}");
            return 2;
        }

        Console.WriteLine($"[1/5] Stopping existing MinimalAD processes/services (if any)...");
        StopServiceAndProcesses();

        Console.WriteLine($"[2/5] Copying binaries to '{installDir}'...");
        string serviceDst = Path.Combine(installDir, "service");
        string uiDst = Path.Combine(installDir, "ui");
        CopyDirectory(serviceSrc, serviceDst);
        CopyDirectory(uiSrc, uiDst);

        // Copy setup/uninstaller binary itself into installDir
        string currentExe = Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "MinimalAD.Setup.exe");
        string selfDir = Path.GetDirectoryName(currentExe)!;
        string setupDst = Path.Combine(installDir, "setup");
        CopyDirectory(selfDir, setupDst);

        // Seed signatures in ProgramData
        string sigSrc = Path.Combine(serviceDst, "signatures");
        string sigDst = MinimalAdPaths.GetSignaturesDir();
        if (Directory.Exists(sigSrc))
        {
            CopyDirectory(sigSrc, sigDst);
        }

        Console.WriteLine($"[3/5] Registering Windows Service '{PipeConstants.ServiceName}'...");
        string serviceExe = Path.Combine(serviceDst, "MinimalAD.Service.exe");
        RunSc($"delete \"{PipeConstants.ServiceName}\"");
        int createRc = RunSc($"create \"{PipeConstants.ServiceName}\" binPath= \"\\\"{serviceExe}\\\"\" start= auto DisplayName= \"{PipeConstants.ServiceDisplayName}\"");
        if (createRc != 0)
        {
            Console.Error.WriteLine($"[ERROR] Failed to register Windows Service (sc.exe exit code {createRc}).");
            return createRc;
        }
        RunSc($"description \"{PipeConstants.ServiceName}\" \"Lightweight .NET 8 antivirus service optimized for Visual Studio, MSBuild, and .NET developers.\"");
        RunSc($"failure \"{PipeConstants.ServiceName}\" reset= 86400 actions= restart/5000/restart/15000/none/0");
        RunSc($"start \"{PipeConstants.ServiceName}\"");

        Console.WriteLine($"[4/5] Registering Tray Auto-Start and Add/Remove Programs uninstall entry...");
        string uiExe = Path.Combine(uiDst, "MinimalAD.exe");
        string uninstallerExe = Path.Combine(setupDst, "MinimalAD.Setup.exe");

        using (var runKey = Registry.LocalMachine.OpenSubKey(RunRegPath, writable: true))
        {
            runKey?.SetValue(RunValueName, $"\"{uiExe}\" --minimized", RegistryValueKind.String);
        }

        long estimatedSizeKb = CalculateDirectorySizeBytes(installDir) / 1024;
        using (var arpKey = Registry.LocalMachine.CreateSubKey(UninstallRegPath))
        {
            arpKey.SetValue("DisplayName", "MinimalAD Lightweight Antivirus");
            arpKey.SetValue("DisplayVersion", "1.0.10");
            arpKey.SetValue("Publisher", "MinimalAD Project");
            arpKey.SetValue("InstallLocation", installDir);
            arpKey.SetValue("DisplayIcon", uiExe);
            arpKey.SetValue("UninstallString", $"\"{uninstallerExe}\" uninstall --install-dir \"{installDir}\"");
            arpKey.SetValue("EstimatedSize", (int)estimatedSizeKb, RegistryValueKind.DWord);
            arpKey.SetValue("NoModify", 1, RegistryValueKind.DWord);
            arpKey.SetValue("NoRepair", 1, RegistryValueKind.DWord);
        }

        Console.WriteLine($"[5/5] Verifying Windows Security Center (WSC) compliance status...");
        var report = WscComplianceInspector.Inspect();
        Console.WriteLine($"  WSC Notice: {report.SummaryConclusion}");
        Console.WriteLine("Installation complete.");
        return 0;
    }

    private static int Uninstall(string[] args)
    {
        if (!IsAdministrator())
        {
            Console.Error.WriteLine("[ERROR] Uninstalling MinimalAD requires Administrator privileges.");
            return 5;
        }

        string installDir = GetArgValue(args, "--install-dir") ?? DefaultInstallDir;
        bool purgeData = args.Any(a => a.Equals("--purge-data", StringComparison.OrdinalIgnoreCase));

        Console.WriteLine("[1/4] Stopping MinimalAD UI and Windows Service...");
        StopServiceAndProcesses();

        Console.WriteLine($"[2/4] Deleting Windows Service '{PipeConstants.ServiceName}'...");
        RunSc($"delete \"{PipeConstants.ServiceName}\"");

        Console.WriteLine("[3/4] Removing Startup and Add/Remove Programs registry entries...");
        using (var runKey = Registry.LocalMachine.OpenSubKey(RunRegPath, writable: true))
        {
            runKey?.DeleteValue(RunValueName, throwOnMissingValue: false);
        }
        using (var userRunKey = Registry.CurrentUser.OpenSubKey(RunRegPath, writable: true))
        {
            userRunKey?.DeleteValue("MinimalADMonitor", throwOnMissingValue: false);
        }
        Registry.LocalMachine.DeleteSubKeyTree(UninstallRegPath, throwOnMissingSubKey: false);

        Console.WriteLine($"[4/4] Cleaning installed files in '{installDir}'...");
        TryDeleteDirectory(Path.Combine(installDir, "service"));
        TryDeleteDirectory(Path.Combine(installDir, "ui"));
        TryDeleteDirectory(Path.Combine(installDir, "clamav"));

        if (purgeData)
        {
            TryDeleteDirectory(MinimalAdPaths.GetDefaultDataRoot());
        }

        // Schedule deferred cleanup of setup folder if running from inside installDir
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

        Console.WriteLine("Post-uninstall Windows Security Center & Microsoft Defender verification:");
        AuditWsc();
        Console.WriteLine("MinimalAD uninstalled cleanly.");
        return 0;
    }

    private static int AuditWsc()
    {
        var report = WscComplianceInspector.Inspect();
        var json = JsonSerializer.Serialize(report, new JsonSerializerOptions { WriteIndented = true });
        Console.WriteLine(json);
        return 0;
    }

    private static async Task<int> RunEicarSelfTestAsync()
    {
        string sigDir = FindSignaturesDirectory();
        var db = SignatureDatabase.LoadFromDirectory(sigDir);
        var engine = new BuiltinClamFormatEngine(db);

        // Construct standard 68-byte EICAR string dynamically in memory to avoid triggering Defender on source code
        string eicarPayload = "X5O!P%@AP[4\\PZX54(P^)7CC)7}" + "$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*";
        byte[] eicarBytes = Encoding.ASCII.GetBytes(eicarPayload);

        using var ms = new MemoryStream(eicarBytes);
        var result = await engine.ScanStreamAsync(ms, "eicar.com (in-memory verification)");

        Console.WriteLine($"Signature DB: v{db.DatabaseVersion}, Loaded={db.GetInfo().TotalSignatures} signatures from '{sigDir}'");
        Console.WriteLine($"EICAR Verdict: {result.Verdict}");
        Console.WriteLine($"Threat Name  : {result.ThreatName}");
        Console.WriteLine($"Engine       : {result.EngineName}");
        Console.WriteLine($"Detail       : {result.Detail}");
        Console.WriteLine($"Elapsed      : {result.Elapsed.TotalMilliseconds:0.00} ms");

        return result.Verdict == ScanVerdict.MalwareDetected ? 0 : 1;
    }

    private static async Task<int> RunBenchmarkAsync(string[] args)
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"MinimalAD-Bench-{Guid.NewGuid():N}");
        string dataRoot = Path.Combine(tempRoot, "data");
        string devProjectDir = Path.Combine(tempRoot, "DevWorkspace", "SampleApp");
        string monitorDir = Path.Combine(tempRoot, "Downloads");
        Directory.CreateDirectory(dataRoot);
        Directory.CreateDirectory(Path.Combine(devProjectDir, "obj", "Debug", "net8.0"));
        Directory.CreateDirectory(Path.Combine(devProjectDir, "bin", "Debug", "net8.0"));
        Directory.CreateDirectory(monitorDir);

        try
        {
            string sigSrc = FindSignaturesDirectory();
            string sigDst = MinimalAdPaths.GetSignaturesDir(dataRoot);
            CopyDirectory(sigSrc, sigDst);

            var configStore = new ConfigStore(MinimalAdPaths.GetConfigPath(dataRoot));
            var cfg = MinimalAdConfig.CreateDefault();
            cfg.MonitoredDirectories = new List<string> { monitorDir };
            cfg.TrustedDevDirectories = new List<string> { Path.Combine(tempRoot, "DevWorkspace") };
            cfg.DevPolicy = DevOptimizationPolicy.SkipBuildArtifacts;
            configStore.Save(cfg);

            var cache = new FileScanCache(MinimalAdPaths.GetScanCachePath(dataRoot), cfg.MaxScanCacheEntries);
            var engine = new CompositeAntivirusEngine(configStore, cache, sigDst);
            var quarantine = new QuarantineManager(MinimalAdPaths.GetQuarantineDir(dataRoot));
            using var monitor = new RealTimeMonitor(configStore, engine, quarantine);

            // 1. Measure idle CPU and RAM over 5 seconds with RealTimeMonitor active
            monitor.Start();
            GC.Collect();
            GC.WaitForPendingFinalizers();
            GC.Collect();

            using var proc = Process.GetCurrentProcess();
            var cpuBefore = proc.TotalProcessorTime;
            var swIdle = Stopwatch.StartNew();
            await Task.Delay(5000);
            swIdle.Stop();
            var cpuAfter = proc.TotalProcessorTime;
            proc.Refresh();

            double idleCpuPercent = ((cpuAfter - cpuBefore).TotalMilliseconds / (swIdle.Elapsed.TotalMilliseconds * Environment.ProcessorCount)) * 100.0;
            double workingSetMb = proc.WorkingSet64 / (1024.0 * 1024.0);
            double privateMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);

            // 2. Create 200 synthetic clean files in Downloads + 200 build artifacts in DevWorkspace/obj & bin
            var downloadFiles = new List<string>(200);
            var payload = new byte[16 * 1024];
            new Random(42).NextBytes(payload);
            for (int i = 0; i < 200; i++)
            {
                string f = Path.Combine(monitorDir, $"sample_{i:D3}.bin");
                await File.WriteAllBytesAsync(f, payload);
                downloadFiles.Add(f);

                string objFile = Path.Combine(devProjectDir, "obj", "Debug", "net8.0", $"temp_{i:D3}.pdb");
                await File.WriteAllBytesAsync(objFile, payload);
            }

            // Cold scan of 200 files
            var swCold = Stopwatch.StartNew();
            foreach (var f in downloadFiles)
            {
                await engine.ScanFileAsync(f, isRealTimeScan: false, bypassCache: false);
            }
            swCold.Stop();

            // Warm scan of same 200 unchanged files (should hit cache 100%)
            long hitsBefore = cache.CacheHits;
            var swWarm = Stopwatch.StartNew();
            foreach (var f in downloadFiles)
            {
                await engine.ScanFileAsync(f, isRealTimeScan: false, bypassCache: false);
            }
            swWarm.Stop();
            long warmHits = cache.CacheHits - hitsBefore;

            // Dev directory optimization test (200 MSBuild obj/.pdb files)
            var swDev = Stopwatch.StartNew();
            var devResults = await engine.ScanDirectoryAsync(devProjectDir);
            swDev.Stop();
            int devSkipped = devResults.Count(r => r.Verdict == ScanVerdict.Skipped);

            var benchReport = new
            {
                CapturedUtc = DateTimeOffset.UtcNow,
                IdleWindowSeconds = Math.Round(swIdle.Elapsed.TotalSeconds, 2),
                IdleCpuPercent = Math.Round(idleCpuPercent, 4),
                WorkingSetMb = Math.Round(workingSetMb, 2),
                PrivateMemoryMb = Math.Round(privateMb, 2),
                ColdScan200FilesMs = Math.Round(swCold.Elapsed.TotalMilliseconds, 2),
                WarmCachedScan200FilesMs = Math.Round(swWarm.Elapsed.TotalMilliseconds, 2),
                CacheHitCount = warmHits,
                CacheSpeedupFactor = swWarm.Elapsed.TotalMilliseconds > 0
                    ? Math.Round(swCold.Elapsed.TotalMilliseconds / swWarm.Elapsed.TotalMilliseconds, 1)
                    : 0,
                DevBuildArtifactsTotal = devResults.Count,
                DevBuildArtifactsSkipped = devSkipped,
                DevScanMs = Math.Round(swDev.Elapsed.TotalMilliseconds, 2)
            };

            Console.WriteLine(JsonSerializer.Serialize(benchReport, new JsonSerializerOptions { WriteIndented = true }));
            return 0;
        }
        finally
        {
            TryDeleteDirectory(tempRoot);
        }
    }

    private static async Task<int> RunPerfMonitorBenchmarkAsync(string[] args)
    {
        int durationSec = 30;
        if (int.TryParse(GetArgValue(args, "--seconds"), out int parsedSec) && parsedSec > 0)
        {
            durationSec = parsedSec;
        }
        string? outPath = GetArgValue(args, "--out");

        using var proc = Process.GetCurrentProcess();
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        proc.Refresh();

        double baselinePrivateMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);
        double baselineWsMb = proc.WorkingSet64 / (1024.0 * 1024.0);
        int baselineHandles = proc.HandleCount;

        string tempSpikeLog = Path.Combine(Path.GetTempPath(), $"minimalad-perfbench-{Guid.NewGuid():N}.jsonl");
        var cfg = PerformanceMonitorConfig.CreateDefault(); // Default: CPU, RAM, DEF @ 1000ms

        using var service = new PerformanceMonitorService(cfg, tempSpikeLog);
        var samples = new List<object>();

        // Warmup 3 seconds
        service.Start();
        await Task.Delay(3000);

        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        proc.Refresh();

        double postInitPrivateMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);
        double postInitWsMb = proc.WorkingSet64 / (1024.0 * 1024.0);
        int postInitHandles = proc.HandleCount;
        var cpuStart = proc.TotalProcessorTime;
        var sw = Stopwatch.StartNew();

        int sampleEverySec = durationSec >= 600 ? 60 : Math.Max(5, durationSec / 6);
        int elapsedSec = 0;

        while (elapsedSec < durationSec)
        {
            int step = Math.Min(sampleEverySec, durationSec - elapsedSec);
            await Task.Delay(step * 1000);
            elapsedSec += step;
            proc.Refresh();

            double curCpuPct = ((proc.TotalProcessorTime - cpuStart).TotalMilliseconds /
                                (sw.Elapsed.TotalMilliseconds * Environment.ProcessorCount)) * 100.0;
            double curPrivMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);
            double curWsMb = proc.WorkingSet64 / (1024.0 * 1024.0);
            var snap = service.LatestSnapshot;

            samples.Add(new
            {
                ElapsedSeconds = elapsedSec,
                CumulativeAvgCpuPercent = Math.Round(curCpuPct, 4),
                PrivateMemoryMb = Math.Round(curPrivMb, 2),
                WorkingSetMb = Math.Round(curWsMb, 2),
                HandleCount = proc.HandleCount,
                SystemCpuPercent = snap?.CpuPercent ?? 0,
                SystemRamPercent = snap?.RamPercent ?? 0,
                DefenderCpuPercent = snap?.DefenderCpuPercent ?? 0,
                DefenderMemoryMb = snap?.DefenderMemoryMb ?? 0
            });
        }

        sw.Stop();
        proc.Refresh();
        var cpuEnd = proc.TotalProcessorTime;

        double avgCpuPct = ((cpuEnd - cpuStart).TotalMilliseconds /
                            (sw.Elapsed.TotalMilliseconds * Environment.ProcessorCount)) * 100.0;
        double finalPrivateMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);
        double finalWsMb = proc.WorkingSet64 / (1024.0 * 1024.0);
        int finalHandles = proc.HandleCount;

        // Capture a rich snapshot with DetailPanelOpen=true to verify all metrics & Task Manager parity
        service.DetailPanelOpen = true;
        await Task.Delay(1200);
        var richSnap = service.SampleOnce();
        service.Stop();

        try { if (File.Exists(tempSpikeLog)) File.Delete(tempSpikeLog); } catch { }

        var report = new
        {
            CapturedUtc = DateTimeOffset.UtcNow,
            DurationSeconds = Math.Round(sw.Elapsed.TotalSeconds, 1),
            RefreshIntervalMs = cfg.RefreshIntervalMs,
            DefaultMetrics = cfg.GetOrderedEnabledMetrics().Select(m => m.ToString()).ToArray(),
            AverageCpuPercent = Math.Round(avgCpuPct, 4),
            CpuTargetUnder0Point1Met = avgCpuPct < 0.1,
            BaselinePrivateMb = Math.Round(baselinePrivateMb, 2),
            PostInitPrivateMb = Math.Round(postInitPrivateMb, 2),
            FinalPrivateMb = Math.Round(finalPrivateMb, 2),
            IncrementalPrivateMb = Math.Round(finalPrivateMb - baselinePrivateMb, 2),
            MemoryDriftDuringRunMb = Math.Round(finalPrivateMb - postInitPrivateMb, 2),
            IncrementalMemoryTargetUnder15MbMet = (finalPrivateMb - baselinePrivateMb) < 15.0,
            BaselineWorkingSetMb = Math.Round(baselineWsMb, 2),
            FinalWorkingSetMb = Math.Round(finalWsMb, 2),
            BaselineHandles = baselineHandles,
            PostInitHandles = postInitHandles,
            FinalHandles = finalHandles,
            HandleDriftDuringRun = finalHandles - postInitHandles,
            LatestRichSnapshot = new
            {
                richSnap.CpuPercent,
                richSnap.CpuFrequencyMhz,
                richSnap.CpuTemperatureC,
                PerCoreCount = richSnap.PerCoreCpuPercent.Length,
                richSnap.RamPercent,
                richSnap.RamUsedGb,
                richSnap.RamTotalGb,
                richSnap.GpuName,
                richSnap.GpuPercent,
                richSnap.GpuTemperatureC,
                richSnap.GpuVramPercent,
                richSnap.GpuVramUsedMb,
                richSnap.GpuVramTotalMb,
                richSnap.DiskReadBytesPerSec,
                richSnap.DiskWriteBytesPerSec,
                richSnap.SsdTemperatureC,
                richSnap.NetDownloadBytesPerSec,
                richSnap.NetUploadBytesPerSec,
                richSnap.DefenderProcessFound,
                richSnap.DefenderCpuPercent,
                richSnap.DefenderMemoryMb,
                DefenderMode = richSnap.DefenderMode.ToString(),
                richSnap.DefenderRealTimeProtectionEnabled,
                richSnap.Defender24hAvgCpu,
                richSnap.Defender24hPeakCpu,
                TopCpuCount = richSnap.TopCpuProcesses.Count,
                TopMemCount = richSnap.TopMemoryProcesses.Count,
                TopDiskCount = richSnap.TopDiskProcesses.Count
            },
            TimeSeries = samples
        };

        string json = JsonSerializer.Serialize(report, new JsonSerializerOptions { WriteIndented = true });
        if (!string.IsNullOrWhiteSpace(outPath))
        {
            var dir = Path.GetDirectoryName(outPath);
            if (!string.IsNullOrWhiteSpace(dir)) Directory.CreateDirectory(dir);
            await File.WriteAllTextAsync(outPath, json);
        }
        Console.WriteLine(json);
        return 0;
    }

    private static string FindSignaturesDirectory()
    {
        var candidates = new[]
        {
            Path.Combine(AppContext.BaseDirectory, "signatures"),
            Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", "signatures")),
            Path.Combine(Environment.CurrentDirectory, "signatures"),
            MinimalAdPaths.GetSignaturesDir()
        };

        foreach (var c in candidates)
        {
            if (Directory.Exists(c) && Directory.EnumerateFiles(c, "*.hsb").Any())
            {
                return c;
            }
        }
        return MinimalAdPaths.GetSignaturesDir();
    }

    private static void StopServiceAndProcesses()
    {
        RunSc($"stop \"{PipeConstants.ServiceName}\"");
        Thread.Sleep(800);

        foreach (var procName in new[] { "MinimalAD", "MinimalAD.UI", "MinimalAD.Service" })
        {
            foreach (var p in Process.GetProcessesByName(procName))
            {
                try
                {
                    p.Kill(entireProcessTree: true);
                    p.WaitForExit(3000);
                }
                catch { }
            }
        }
    }

    private static int RunSc(string arguments)
    {
        try
        {
            using var p = Process.Start(new ProcessStartInfo
            {
                FileName = "sc.exe",
                Arguments = arguments,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true
            });
            if (p is null) return -1;
            p.WaitForExit(15_000);
            return p.ExitCode;
        }
        catch
        {
            return -1;
        }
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
