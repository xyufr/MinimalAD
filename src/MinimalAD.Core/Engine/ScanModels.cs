namespace MinimalAD.Core.Engine;

public enum ScanVerdict
{
    Clean = 0,
    MalwareDetected = 1,
    Skipped = 2,
    Error = 3
}

public sealed record ScanResult(
    string FilePath,
    ScanVerdict Verdict,
    string? ThreatName,
    string EngineName,
    TimeSpan Elapsed,
    bool FromCache = false,
    string? Detail = null,
    DateTimeOffset? ScannedUtc = null)
{
    public DateTimeOffset TimestampUtc => ScannedUtc ?? DateTimeOffset.UtcNow;
}

public sealed record SignatureDatabaseInfo(
    string DatabaseVersion,
    int HashSignatureCount,
    int PatternSignatureCount,
    int CvdSignatureCount,
    int LoadedFileCount,
    DateTimeOffset LoadedUtc,
    IReadOnlyList<string> LoadedFiles)
{
    public int TotalSignatures => HashSignatureCount + PatternSignatureCount + CvdSignatureCount;
}

public interface IAntivirusEngine
{
    string EngineName { get; }
    bool IsAvailable { get; }
    string DatabaseVersion { get; }
    Task<ScanResult> ScanFileAsync(string filePath, CancellationToken cancellationToken = default);
    Task<ScanResult> ScanStreamAsync(Stream stream, string virtualName, CancellationToken cancellationToken = default);
}
