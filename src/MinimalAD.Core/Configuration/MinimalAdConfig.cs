using System.Text.Json.Serialization;

namespace MinimalAD.Core.Configuration;

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum EngineBackendMode
{
    Auto = 0,
    BuiltinLightweight = 1,
    ClamAvExternal = 2
}

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum DevOptimizationPolicy
{
    /// <summary>
    /// Inside trusted dev directories, skip intermediate build artifacts (bin/obj/.vs/.git/packages/.pdb/.ilk/etc.)
    /// while still allowing explicit manual scans.
    /// </summary>
    SkipBuildArtifacts = 0,

    /// <summary>
    /// Skip all real-time scans inside trusted dev directories (maximum MSBuild/VS throughput).
    /// Manual scans still scan everything unless explicitly skipped.
    /// </summary>
    SkipAllRealTimeInTrustedDirs = 1,

    /// <summary>
    /// Disable developer directory optimizations.
    /// </summary>
    Disabled = 2
}

public sealed class MinimalAdConfig
{
    /// <summary>
    /// UI language code ("en-US" default, or "zh-CN").
    /// </summary>
    public string Language { get; set; } = "en-US";

    public bool RealTimeProtectionEnabled { get; set; } = true;
    public bool AutoQuarantineThreats { get; set; } = true;
    public EngineBackendMode EngineMode { get; set; } = EngineBackendMode.Auto;
    public DevOptimizationPolicy DevPolicy { get; set; } = DevOptimizationPolicy.SkipBuildArtifacts;

    /// <summary>
    /// Maximum file size scanned during real-time protection (default 64 MB) to prevent I/O stalls on large VHD/ISO/PDB files.
    /// </summary>
    public long MaxRealTimeScanFileSizeBytes { get; set; } = 64L * 1024 * 1024;

    /// <summary>
    /// Maximum cached scan entries in memory/disk to cap memory usage.
    /// </summary>
    public int MaxScanCacheEntries { get; set; } = 50_000;

    /// <summary>
    /// Debounce window (ms) for FileSystemWatcher burst events to avoid scanning half-written files.
    /// </summary>
    public int RealTimeDebounceMs { get; set; } = 350;

    /// <summary>
    /// Automatic signature check interval in hours (0 disables automatic polling).
    /// </summary>
    public int AutoUpdateIntervalHours { get; set; } = 12;

    /// <summary>
    /// Optional path to official ClamAV Windows x64 installation (containing clamscan.exe / freshclam.exe).
    /// </summary>
    public string ClamAvDirectory { get; set; } = string.Empty;

    /// <summary>
    /// Optional HTTPS signature feed URLs (.hsb, .hdb, .ndb, or manifest.json) for lightweight updates.
    /// </summary>
    public List<string> SignatureFeedUrls { get; set; } = new();

    /// <summary>
    /// High-risk ingress folders monitored by real-time protection.
    /// Monitoring ingress directories rather than recursively watching all of C:\ keeps idle CPU near 0%
    /// and avoids interfering with Visual Studio / MSBuild I/O storms.
    /// </summary>
    public List<string> MonitoredDirectories { get; set; } = new();

    /// <summary>
    /// Trusted developer workspaces and toolchain directories optimized for Visual Studio / MSBuild / .NET.
    /// </summary>
    public List<string> TrustedDevDirectories { get; set; } = new();

    /// <summary>
    /// Directory segment names automatically recognized as build/toolchain intermediate folders inside trusted dev roots.
    /// </summary>
    public List<string> BuildArtifactFolderNames { get; set; } = new()
    {
        "bin", "obj", ".vs", ".git", ".nuget", "packages", "node_modules", "TestResults", ".idea", "BenchmarkDotNet.Artifacts"
    };

    /// <summary>
    /// Extensions skipped in trusted dev directories under SkipBuildArtifacts policy.
    /// </summary>
    public List<string> BuildArtifactExtensions { get; set; } = new()
    {
        ".pdb", ".obj", ".ilk", ".tlog", ".iobj", ".ipdb", ".pch", ".idb", ".lastbuildstate",
        ".cache", ".nupkg", ".snupkg", ".g.cs", ".generated.cs", ".deps.json", ".runtimeconfig.json",
        ".suo", ".user", ".db-wal", ".db-shm", ".lock"
    };

    /// <summary>
    /// High-risk extensions prioritized for real-time scanning. Empty list scans all extensions.
    /// </summary>
    public List<string> PriorityRealTimeExtensions { get; set; } = new()
    {
        ".exe", ".dll", ".sys", ".scr", ".com", ".bat", ".cmd", ".ps1", ".psm1", ".vbs", ".vbe",
        ".js", ".jse", ".wsf", ".wsh", ".msi", ".msp", ".hta", ".jar", ".lnk", ".iso", ".img",
        ".zip", ".7z", ".rar", ".cab", ".txt", ".doc", ".docx", ".xls", ".xlsx", ".pdf"
    };

    /// <summary>
    /// Taskbar Performance Monitor configuration (completely independent of antivirus service).
    /// </summary>
    public PerformanceMonitorConfig PerformanceMonitor { get; set; } = PerformanceMonitorConfig.CreateDefault();

    public static MinimalAdConfig CreateDefault()
    {
        var config = new MinimalAdConfig();
        var userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);

        if (!string.IsNullOrWhiteSpace(userProfile))
        {
            AddIfNotEmpty(config.MonitoredDirectories, Path.Combine(userProfile, "Downloads"));
            AddIfNotEmpty(config.MonitoredDirectories, Path.Combine(userProfile, "Desktop"));
            AddIfNotEmpty(config.TrustedDevDirectories, Path.Combine(userProfile, ".nuget", "packages"));
            AddIfNotEmpty(config.TrustedDevDirectories, Path.Combine(userProfile, "source", "repos"));
        }

        AddIfNotEmpty(config.TrustedDevDirectories, @"C:\Program Files\dotnet");
        AddIfNotEmpty(config.TrustedDevDirectories, @"C:\Program Files\Microsoft Visual Studio");
        AddIfNotEmpty(config.TrustedDevDirectories, @"C:\Program Files (x86)\Microsoft Visual Studio");

        var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (!string.IsNullOrWhiteSpace(localAppData))
        {
            AddIfNotEmpty(config.TrustedDevDirectories, Path.Combine(localAppData, "Microsoft", "VisualStudio"));
            AddIfNotEmpty(config.TrustedDevDirectories, Path.Combine(localAppData, "NuGet"));
        }

        return config;
    }

    private static void AddIfNotEmpty(List<string> list, string path)
    {
        if (!string.IsNullOrWhiteSpace(path) && !list.Contains(path, StringComparer.OrdinalIgnoreCase))
        {
            list.Add(path);
        }
    }
}
