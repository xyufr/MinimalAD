using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using MinimalAD.Core.Caching;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Optimization;
using MinimalAD.Core.Protection;
using MinimalAD.Core.SecurityCenter;
using Xunit;

namespace MinimalAD.Tests;

public sealed class MinimalAdCoreTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly string _signaturesDir;

    public MinimalAdCoreTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"MinimalAD.Tests.{Guid.NewGuid():N}");
        _signaturesDir = Path.Combine(_tempRoot, "signatures");
        Directory.CreateDirectory(_signaturesDir);

        // Copy repository base ClamAV-compatible signature files
        string repoSigs = FindRepoSignaturesDir();
        foreach (var file in Directory.EnumerateFiles(repoSigs))
        {
            File.Copy(file, Path.Combine(_signaturesDir, Path.GetFileName(file)), overwrite: true);
        }
    }

    private static string BuildEicarString() =>
        "X5O!P%@AP[4\\PZX54(P^)7CC)7}" + "$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*";

    [Fact]
    public async Task EicarPayload_IsDetected_BySha256Hsb_Md5Hdb_And_NdbPattern()
    {
        byte[] eicarBytes = Encoding.ASCII.GetBytes(BuildEicarString());
        Assert.Equal(68, eicarBytes.Length);

        // 1. Default combined database (hits SHA-256 .hsb first)
        var fullDb = SignatureDatabase.LoadFromDirectory(_signaturesDir);
        var fullEngine = new BuiltinClamFormatEngine(fullDb);
        using (var ms = new MemoryStream(eicarBytes))
        {
            var res = await fullEngine.ScanStreamAsync(ms, "eicar.com");
            Assert.Equal(ScanVerdict.MalwareDetected, res.Verdict);
            Assert.Equal("Eicar-Test-Signature", res.ThreatName);
        }

        // 2. MD5-only .hdb database
        var md5Db = new SignatureDatabase();
        md5Db.LoadHashFile(Path.Combine(_signaturesDir, "minimalad-base.hdb"), isSha256: false);
        var md5Engine = new BuiltinClamFormatEngine(md5Db);
        using (var ms = new MemoryStream(eicarBytes))
        {
            var res = await md5Engine.ScanStreamAsync(ms, "eicar-md5.com");
            Assert.Equal(ScanVerdict.MalwareDetected, res.Verdict);
            Assert.Equal("Eicar-Test-Signature.MD5", res.ThreatName);
        }

        // 3. Body byte-pattern .ndb database
        var ndbDb = new SignatureDatabase();
        ndbDb.LoadNdbFile(Path.Combine(_signaturesDir, "minimalad-base.ndb"));
        var ndbEngine = new BuiltinClamFormatEngine(ndbDb);
        using (var ms = new MemoryStream(eicarBytes))
        {
            var res = await ndbEngine.ScanStreamAsync(ms, "eicar-ndb.com");
            Assert.Equal(ScanVerdict.MalwareDetected, res.Verdict);
            Assert.Equal("Eicar-Test-Signature.NDB", res.ThreatName);
        }
    }

    [Fact]
    public async Task ScanCache_AvoidsRescanningUnchangedFiles_AndInvalidatesOnChange()
    {
        var configStore = new ConfigStore(Path.Combine(_tempRoot, "config.json"));
        var cfg = MinimalAdConfig.CreateDefault();
        cfg.DevPolicy = DevOptimizationPolicy.Disabled;
        configStore.Save(cfg);

        var cachePath = Path.Combine(_tempRoot, "scan-cache.json");
        var cache = new FileScanCache(cachePath);
        var engine = new CompositeAntivirusEngine(configStore, cache, _signaturesDir);

        var sampleFile = Path.Combine(_tempRoot, "clean-doc.txt");
        await File.WriteAllTextAsync(sampleFile, "MinimalAD clean developer source file v1");

        var first = await engine.ScanFileAsync(sampleFile);
        Assert.Equal(ScanVerdict.Clean, first.Verdict);
        Assert.False(first.FromCache);

        var second = await engine.ScanFileAsync(sampleFile);
        Assert.Equal(ScanVerdict.Clean, second.Verdict);
        Assert.True(second.FromCache);

        // Modify file -> cache must miss and re-scan
        await File.WriteAllTextAsync(sampleFile, "MinimalAD modified content with new size and mtime");
        File.SetLastWriteTimeUtc(sampleFile, DateTime.UtcNow.AddSeconds(5));

        var third = await engine.ScanFileAsync(sampleFile);
        Assert.Equal(ScanVerdict.Clean, third.Verdict);
        Assert.False(third.FromCache);
    }

    [Fact]
    public void DevEnvironmentFilter_SkipsBuildArtifactsInTrustedDirs_ButScansUntrustedDownloads()
    {
        var trustedRoot = Path.Combine(_tempRoot, "Repos");
        var cfg = MinimalAdConfig.CreateDefault();
        cfg.TrustedDevDirectories = new List<string> { trustedRoot };
        cfg.DevPolicy = DevOptimizationPolicy.SkipBuildArtifacts;

        var filter = new DevEnvironmentFilter();

        var pdbInObj = Path.Combine(trustedRoot, "MyApp", "obj", "Debug", "net8.0", "MyApp.pdb");
        var dllInBin = Path.Combine(trustedRoot, "MyApp", "bin", "Release", "net8.0", "MyApp.dll");
        var csSource = Path.Combine(trustedRoot, "MyApp", "Program.cs");
        var untrustedExe = Path.Combine(_tempRoot, "Downloads", "installer.exe");

        Assert.True(filter.Evaluate(pdbInObj, cfg, isRealTimeScan: true).ShouldSkip);
        Assert.True(filter.Evaluate(dllInBin, cfg, isRealTimeScan: true).ShouldSkip);
        Assert.False(filter.Evaluate(csSource, cfg, isRealTimeScan: true).ShouldSkip);
        Assert.False(filter.Evaluate(untrustedExe, cfg, isRealTimeScan: true).ShouldSkip);

        // With SkipAllRealTimeInTrustedDirs, even Program.cs is skipped in real-time mode, but scanned on manual scan
        cfg.DevPolicy = DevOptimizationPolicy.SkipAllRealTimeInTrustedDirs;
        Assert.True(filter.Evaluate(csSource, cfg, isRealTimeScan: true).ShouldSkip);
        Assert.False(filter.Evaluate(csSource, cfg, isRealTimeScan: false).ShouldSkip);
    }

    [Fact]
    public void QuarantineManager_ObfuscatesRestoresAndDeletesPayload()
    {
        var qDir = Path.Combine(_tempRoot, "quarantine");
        var manager = new QuarantineManager(qDir);

        var payloadPath = Path.Combine(_tempRoot, "suspicious.bin");
        byte[] original = Encoding.UTF8.GetBytes("MINIMALAD_SYNTHETIC_MALWARE_TEST_PAYLOAD_12345");
        File.WriteAllBytes(payloadPath, original);

        var item = manager.QuarantineFile(payloadPath, "Test.Synthetic.Malware");
        Assert.False(File.Exists(payloadPath));
        Assert.True(File.Exists(item.VaultFilePath));

        // Verify vault bytes are obfuscated (not plaintext)
        byte[] vaultBytes = File.ReadAllBytes(item.VaultFilePath);
        Assert.NotEqual(original, vaultBytes);
        Assert.Single(manager.ListItems());

        // Restore and verify byte-for-byte identity
        Assert.True(manager.Restore(item.Id));
        Assert.True(File.Exists(payloadPath));
        Assert.Equal(original, File.ReadAllBytes(payloadPath));
        Assert.Empty(manager.ListItems());
    }

    [Fact]
    public async Task SignatureUpdater_ImportsCustomClamAvHsb_AndDetectsMatchingFile()
    {
        var configStore = new ConfigStore(Path.Combine(_tempRoot, "config.json"));
        configStore.Save(MinimalAdConfig.CreateDefault());
        var cache = new FileScanCache();
        var engine = new CompositeAntivirusEngine(configStore, cache, _signaturesDir);
        var updater = new SignatureUpdater(_signaturesDir, configStore, engine);

        byte[] customSample = Encoding.UTF8.GetBytes("MINIMALAD-UNIT-TEST-SYNTHETIC-SAMPLE-998877");
        string sha256 = Convert.ToHexString(SHA256.HashData(customSample)).ToLowerInvariant();

        string newHsbFile = Path.Combine(_tempRoot, "custom-update.hsb");
        await File.WriteAllTextAsync(newHsbFile, $"{sha256}:{customSample.Length}:Test.MinimalAD.CustomSample\n");

        var updateRes = updater.ImportLocalSignatureFile(newHsbFile);
        Assert.True(updateRes.Success);

        string targetFile = Path.Combine(_tempRoot, "sample.exe");
        await File.WriteAllBytesAsync(targetFile, customSample);

        var scanRes = await engine.ScanFileAsync(targetFile);
        Assert.Equal(ScanVerdict.MalwareDetected, scanRes.Verdict);
        Assert.Equal("Test.MinimalAD.CustomSample", scanRes.ThreatName);
    }

    [Fact]
    public async Task RealTimeMonitor_DetectsAndAutoQuarantinesSyntheticThreat_WithLowIdleCpu()
    {
        var watchDir = Path.Combine(_tempRoot, "WatchedDownloads");
        Directory.CreateDirectory(watchDir);

        var configStore = new ConfigStore(Path.Combine(_tempRoot, "rt-config.json"));
        var cfg = MinimalAdConfig.CreateDefault();
        cfg.MonitoredDirectories = new List<string> { watchDir };
        cfg.RealTimeProtectionEnabled = true;
        cfg.AutoQuarantineThreats = true;
        cfg.RealTimeDebounceMs = 100;
        cfg.DevPolicy = DevOptimizationPolicy.Disabled;
        configStore.Save(cfg);

        byte[] syntheticThreat = Encoding.UTF8.GetBytes("MINIMALAD-REALTIME-TEST-SYNTHETIC-THREAT-2026");
        string hash = Convert.ToHexString(SHA256.HashData(syntheticThreat)).ToLowerInvariant();
        await File.WriteAllTextAsync(
            Path.Combine(_signaturesDir, "rt-test.hsb"),
            $"{hash}:{syntheticThreat.Length}:Test.RealTime.Synthetic\n");

        var cache = new FileScanCache();
        var engine = new CompositeAntivirusEngine(configStore, cache, _signaturesDir);
        var quarantine = new QuarantineManager(Path.Combine(_tempRoot, "rt-quarantine"));
        using var monitor = new RealTimeMonitor(configStore, engine, quarantine);

        var detectedTcs = new TaskCompletionSource<ThreatEventArgs>(TaskCreationOptions.RunContinuationsAsynchronously);
        monitor.ThreatDetected += args => detectedTcs.TrySetResult(args);
        monitor.Start();
        Assert.True(monitor.IsRunning);
        Assert.Single(monitor.ActiveWatchedDirectories);

        // Drop synthetic threat file into watched folder
        var droppedPath = Path.Combine(watchDir, "dropper.exe");
        await File.WriteAllBytesAsync(droppedPath, syntheticThreat);

        var completed = await Task.WhenAny(detectedTcs.Task, Task.Delay(5000));
        Assert.Same(detectedTcs.Task, completed);

        var threatArgs = await detectedTcs.Task;
        Assert.Equal("Test.RealTime.Synthetic", threatArgs.Result.ThreatName);
        Assert.NotNull(threatArgs.QuarantinedItem);
        Assert.False(File.Exists(droppedPath));
    }

    [Fact]
    public void WscComplianceInspector_HonestlyReportsOfficialMicrosoftBlockers()
    {
        var report = WscComplianceInspector.Inspect();

        Assert.False(report.CanLegallyRegisterWithWsc);
        Assert.False(report.IsCurrentProcessAmPpl);
        Assert.Contains(report.TechnicalBlockers, b => b.Requirement.Contains("MVI", StringComparison.OrdinalIgnoreCase) && !b.IsMet);
        Assert.Contains(report.TechnicalBlockers, b => b.Requirement.Contains("ELAM", StringComparison.OrdinalIgnoreCase) && !b.IsMet);
        Assert.Contains(report.TechnicalBlockers, b => b.Requirement.Contains("AM-PPL", StringComparison.OrdinalIgnoreCase) && !b.IsMet);
    }

    [Fact]
    public void DefenderOptimizer_BuildsValidOfficialPowerShellScripts_ForCpuCap5AndDevExclusions()
    {
        var devDir = Path.Combine(_tempRoot, "MyVsRepo");
        Directory.CreateDirectory(devDir);

        string cpuOnlyScript = DefenderOptimizer.BuildApplyScript(new[] { devDir }, includeDevExclusions: false, targetCpuLoadPercent: 5);
        Assert.Contains("Set-MpPreference -ScanAvgCPULoadFactor 5 -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false -EnableLowCpuPriority $true", cpuOnlyScript);
        Assert.DoesNotContain("Add-MpPreference", cpuOnlyScript);

        string fullScript = DefenderOptimizer.BuildApplyScript(new[] { devDir }, includeDevExclusions: true, targetCpuLoadPercent: 5);
        Assert.Contains("Add-MpPreference -ExclusionPath", fullScript);
        Assert.Contains(devDir, fullScript);
        Assert.Contains("devenv.exe", fullScript);
        Assert.Contains("MSBuild.exe", fullScript);
        Assert.Contains("dotnet.exe", fullScript);
        Assert.Contains("VBCSCompiler.exe", fullScript);

        string restoreScript = DefenderOptimizer.BuildRestoreDefaultsScript(new[] { devDir });
        Assert.Contains("Set-MpPreference -ScanAvgCPULoadFactor 50", restoreScript);
        Assert.Contains("Remove-MpPreference -ExclusionProcess", restoreScript);

        // Verify Windows 11 non-admin exclusion redaction string is detected honestly (never counted as 1 path)
        var redacted = DefenderOptimizer.BuildStateFromRaw(
            cpuFactor: 5,
            schedOnly: false,
            disableOnIdle: false,
            lowPriority: true,
            rawPaths: new[] { "N/A: Must be an administrator to view exclusions" },
            rawProcs: new[] { "N/A: Must be an administrator to view exclusions" });
        Assert.True(redacted.ExclusionsRequireAdmin);
        Assert.Empty(redacted.ExcludedPaths);
        Assert.Empty(redacted.ExcludedProcesses);
        Assert.Equal(0, redacted.MatchedDevProcessCount);
    }

    [Fact]
    public void DevEnvironmentDetector_RepairsSystemProfilePaths_AndDiscoversRealVisualStudioInstalls()
    {
        var cfg = new MinimalAdConfig
        {
            MonitoredDirectories = new List<string>
            {
                @"C:\WINDOWS\system32\config\systemprofile\Downloads",
                @"C:\WINDOWS\system32\config\systemprofile\Desktop"
            },
            TrustedDevDirectories = new List<string>
            {
                @"C:\WINDOWS\system32\config\systemprofile\.nuget\packages",
                @"C:\Program Files\Microsoft Visual Studio",
                @"E:\Work"
            }
        };

        bool repaired = DevEnvironmentDetector.RepairConfigPathsForInteractiveUser(cfg);
        Assert.True(repaired);
        Assert.DoesNotContain(cfg.MonitoredDirectories, DevEnvironmentDetector.IsSystemProfilePath);
        Assert.DoesNotContain(cfg.TrustedDevDirectories, DevEnvironmentDetector.IsSystemProfilePath);
        Assert.Contains(@"E:\Work", cfg.TrustedDevDirectories);
    }

    [Fact]
    public void Themes_LightSunnyAndDark_DefineTheSameResourceKeys()
    {
        string themesDir = Path.GetFullPath(Path.Combine(FindRepoSignaturesDir(), "..", "src", "MinimalAD.UI", "Themes"));
        string[] KeysOf(string theme) => System.Text.RegularExpressions.Regex
            .Matches(File.ReadAllText(Path.Combine(themesDir, $"Theme.{theme}.xaml")), "x:Key=\"([^\"]+)\"")
            .Select(m => m.Groups[1].Value)
            .Order()
            .ToArray();

        var light = KeysOf("Light");
        Assert.NotEmpty(light);
        Assert.Equal(light, KeysOf("Sunny"));
        Assert.Equal(light, KeysOf("Dark"));
    }

    [Theory]
    [InlineData("zh-CN")]
    [InlineData("fr-FR")]
    public void Localization_DefaultsToEnglish_AndTranslationsHaveSameKeysAndPlaceholders(string language)
    {
        Assert.Equal("en-US", MinimalAdConfig.CreateDefault().Language);

        var english = ReadStrings("en-US");
        var translated = ReadStrings(language);
        Assert.NotEmpty(english);
        Assert.Equal(english.Keys.Order(), translated.Keys.Order());
        foreach (var (key, text) in english)
        {
            Assert.False(string.IsNullOrWhiteSpace(translated[key]), key);
            Assert.True(Placeholders(text).SequenceEqual(Placeholders(translated[key])), key);
        }
    }

    private static string[] Placeholders(string text) =>
        System.Text.RegularExpressions.Regex.Matches(text, @"\{\d+[^}]*\}").Select(m => m.Value).Distinct().Order().ToArray();

    private static Dictionary<string, string> ReadStrings(string language)
    {
        string repoRoot = Path.GetFullPath(Path.Combine(FindRepoSignaturesDir(), ".."));
        var doc = System.Xml.Linq.XDocument.Load(
            Path.Combine(repoRoot, "src", "MinimalAD.UI", "Localization", $"Strings.{language}.xaml"));
        System.Xml.Linq.XNamespace xNs = "http://schemas.microsoft.com/winfx/2006/xaml";
        return doc.Root!.Elements().ToDictionary(el => el.Attribute(xNs + "Key")!.Value, el => el.Value);
    }

    private static string FindRepoSignaturesDir()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(dir.FullName, "signatures");
            if (Directory.Exists(candidate) && File.Exists(Path.Combine(candidate, "minimalad-base.hsb")))
            {
                return candidate;
            }
            dir = dir.Parent;
        }
        throw new DirectoryNotFoundException("Could not locate repository signatures directory.");
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_tempRoot))
            {
                Directory.Delete(_tempRoot, recursive: true);
            }
        }
        catch { }
    }
}
