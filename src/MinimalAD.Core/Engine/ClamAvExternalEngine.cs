using System.Diagnostics;

namespace MinimalAD.Core.Engine;

/// <summary>
/// Integrates official Cisco Talos ClamAV Windows x64 binaries (clamscan.exe / clamdscan.exe / freshclam.exe).
/// Uses on-demand invocation by default so idle memory stays at 0 MB (instead of keeping a ~1.3 GB clamd daemon resident).
/// </summary>
public sealed class ClamAvExternalEngine : IAntivirusEngine
{
    private readonly string _signaturesDir;
    private string? _clamScanPath;
    private string? _freshClamPath;
    private string _databaseVersion = "ClamAV-External";

    public ClamAvExternalEngine(string signaturesDir, string? configuredClamAvDir = null)
    {
        _signaturesDir = signaturesDir;
        DetectBinaries(configuredClamAvDir);
    }

    public string EngineName => "ClamAV Official Engine (clamscan)";
    public bool IsAvailable => !string.IsNullOrEmpty(_clamScanPath) && File.Exists(_clamScanPath);
    public string? ClamScanPath => _clamScanPath;
    public string? FreshClamPath => _freshClamPath;
    public string DatabaseVersion => _databaseVersion;

    public void DetectBinaries(string? configuredClamAvDir)
    {
        var candidates = new List<string>();
        if (!string.IsNullOrWhiteSpace(configuredClamAvDir))
        {
            candidates.Add(configuredClamAvDir);
        }

        candidates.Add(Path.Combine(AppContext.BaseDirectory, "clamav"));
        candidates.Add(@"C:\Program Files\MinimalAD\clamav");
        candidates.Add(@"C:\Program Files\ClamAV");
        candidates.Add(@"C:\Program Files (x86)\ClamAV");

        var envPath = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
        foreach (var segment in envPath.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            candidates.Add(segment.Trim());
        }

        _clamScanPath = null;
        _freshClamPath = null;

        foreach (var dir in candidates.Distinct(StringComparer.OrdinalIgnoreCase))
        {
            if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir))
            {
                continue;
            }

            var clamScan = Path.Combine(dir, "clamscan.exe");
            if (_clamScanPath is null && File.Exists(clamScan))
            {
                _clamScanPath = clamScan;
            }

            var freshClam = Path.Combine(dir, "freshclam.exe");
            if (_freshClamPath is null && File.Exists(freshClam))
            {
                _freshClamPath = freshClam;
            }
        }
    }

    public void UpdateDatabaseVersionLabel(string version)
    {
        if (!string.IsNullOrWhiteSpace(version))
        {
            _databaseVersion = version;
        }
    }

    public async Task<ScanResult> ScanFileAsync(string filePath, CancellationToken cancellationToken = default)
    {
        var sw = Stopwatch.StartNew();
        if (!IsAvailable || _clamScanPath is null)
        {
            return new ScanResult(filePath, ScanVerdict.Skipped, null, EngineName, sw.Elapsed, Detail: "ClamAV binary not installed");
        }

        if (!File.Exists(filePath))
        {
            return new ScanResult(filePath, ScanVerdict.Skipped, null, EngineName, sw.Elapsed, Detail: "File not found");
        }

        try
        {
            var psi = new ProcessStartInfo
            {
                FileName = _clamScanPath,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true
            };

            psi.ArgumentList.Add("--no-summary");
            psi.ArgumentList.Add("--infected");
            if (Directory.Exists(_signaturesDir) && Directory.EnumerateFiles(_signaturesDir).Any())
            {
                psi.ArgumentList.Add("--database");
                psi.ArgumentList.Add(_signaturesDir);
            }
            psi.ArgumentList.Add(filePath);

            using var process = Process.Start(psi);
            if (process is null)
            {
                return new ScanResult(filePath, ScanVerdict.Error, null, EngineName, sw.Elapsed, Detail: "Failed to launch clamscan.exe");
            }

            var stdoutTask = process.StandardOutput.ReadToEndAsync(cancellationToken);
            var stderrTask = process.StandardError.ReadToEndAsync(cancellationToken);
            await process.WaitForExitAsync(cancellationToken).ConfigureAwait(false);

            string stdout = (await stdoutTask.ConfigureAwait(false)).Trim();
            string stderr = (await stderrTask.ConfigureAwait(false)).Trim();

            return process.ExitCode switch
            {
                0 => new ScanResult(filePath, ScanVerdict.Clean, null, EngineName, sw.Elapsed),
                1 => new ScanResult(filePath, ScanVerdict.MalwareDetected, ParseClamThreatName(stdout), EngineName, sw.Elapsed, Detail: stdout),
                _ => new ScanResult(filePath, ScanVerdict.Error, null, EngineName, sw.Elapsed, Detail: string.IsNullOrWhiteSpace(stderr) ? stdout : stderr)
            };
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception ex)
        {
            return new ScanResult(filePath, ScanVerdict.Error, null, EngineName, sw.Elapsed, Detail: ex.Message);
        }
    }

    public async Task<ScanResult> ScanStreamAsync(Stream stream, string virtualName, CancellationToken cancellationToken = default)
    {
        if (!IsAvailable)
        {
            return new ScanResult(virtualName, ScanVerdict.Skipped, null, EngineName, TimeSpan.Zero, Detail: "ClamAV binary not installed");
        }

        string tempFile = Path.Combine(Path.GetTempPath(), $"minimalad-stream-{Guid.NewGuid():N}.tmp");
        try
        {
            await using (var fs = File.Create(tempFile))
            {
                await stream.CopyToAsync(fs, cancellationToken).ConfigureAwait(false);
            }
            var result = await ScanFileAsync(tempFile, cancellationToken).ConfigureAwait(false);
            return result with { FilePath = virtualName };
        }
        finally
        {
            try { if (File.Exists(tempFile)) File.Delete(tempFile); } catch { }
        }
    }

    private static string ParseClamThreatName(string stdout)
    {
        // Standard clamscan line format: "<path>: <ThreatName> FOUND"
        foreach (var rawLine in stdout.Split('\n', StringSplitOptions.RemoveEmptyEntries))
        {
            var line = rawLine.Trim();
            if (!line.EndsWith(" FOUND", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var withoutFound = line[..^6].Trim();
            int colonIdx = withoutFound.LastIndexOf(':');
            if (colonIdx >= 0 && colonIdx + 1 < withoutFound.Length)
            {
                return withoutFound[(colonIdx + 1)..].Trim();
            }
        }
        return "ClamAV.Malware.Detected";
    }
}
