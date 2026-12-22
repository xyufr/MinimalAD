using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Protection;
using MinimalAD.Core.SecurityCenter;

namespace MinimalAD.Core.Ipc;

public static class PipeConstants
{
    public const string PipeName = "MinimalAD.Service.Ipc.v1";
    public const string ServiceName = "MinimalADService";
    public const string ServiceDisplayName = "MinimalAD Lightweight Antivirus Service";
}

public sealed record IpcRequest(
    string Action,
    string? TargetPath = null,
    string? PayloadJson = null);

public sealed record IpcResponse(
    bool Success,
    string? ErrorMessage = null,
    string? PayloadJson = null);

public sealed record ServiceTelemetrySnapshot(
    bool ServiceConnected,
    bool RealTimeProtectionRunning,
    string ActiveEngine,
    bool ExternalClamAvAvailable,
    SignatureDatabaseInfo DatabaseInfo,
    long TotalFilesScanned,
    long TotalThreatsDetected,
    long TotalDevOptimizationSkipped,
    int ScanCacheCount,
    long ScanCacheHits,
    long ScanCacheMisses,
    int QuarantineCount,
    double ServiceCpuPercent,
    double ServiceWorkingSetMb,
    double ServicePrivateMemoryMb,
    IReadOnlyList<string> ActiveWatchedDirectories,
    IReadOnlyList<ScanResult> RecentEvents);

public sealed record DirectoryScanSummary(
    string TargetPath,
    int TotalEvaluated,
    int CleanCount,
    int ThreatCount,
    int SkippedCount,
    int CacheHitCount,
    double ElapsedMilliseconds,
    IReadOnlyList<ScanResult> Threats,
    IReadOnlyList<ScanResult> SampleResults);
