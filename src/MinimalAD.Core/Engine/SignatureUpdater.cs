using System.Diagnostics;
using System.Security.Cryptography;
using System.Text.Json;
using MinimalAD.Core.Configuration;

namespace MinimalAD.Core.Engine;

public sealed record SignatureUpdateResult(
    bool Success,
    string Message,
    string NewDatabaseVersion,
    int TotalSignatures,
    string SourceUsed);

/// <summary>
/// Updates virus signatures via:
/// 1. Official ClamAV freshclam.exe (Cisco Talos main.cvd / daily.cvd / bytecode.cvd) when installed.
/// 2. Configured HTTPS lightweight ClamAV-format feeds (.hsb / .hdb / .ndb / manifest.json).
/// 3. Local file/folder import for offline or air-gapped environments.
/// </summary>
public sealed class SignatureUpdater
{
    private static readonly HttpClient SharedHttp = new()
    {
        Timeout = TimeSpan.FromSeconds(30)
    };

    private readonly string _signaturesDir;
    private readonly ConfigStore _configStore;
    private readonly CompositeAntivirusEngine _engine;

    public SignatureUpdater(string signaturesDir, ConfigStore configStore, CompositeAntivirusEngine engine)
    {
        _signaturesDir = signaturesDir;
        _configStore = configStore;
        _engine = engine;
    }

    public async Task<SignatureUpdateResult> UpdateAsync(CancellationToken cancellationToken = default)
    {
        Directory.CreateDirectory(_signaturesDir);
        var config = _configStore.Load();

        // 1. Prefer official ClamAV freshclam.exe when installed
        if (!string.IsNullOrEmpty(_engine.FreshClamPath) && File.Exists(_engine.FreshClamPath))
        {
            var freshResult = await RunFreshClamAsync(_engine.FreshClamPath, cancellationToken).ConfigureAwait(false);
            if (freshResult.Success)
            {
                return freshResult;
            }
        }

        // 2. Pull configured HTTPS feeds (.hsb/.hdb/.ndb)
        if (config.SignatureFeedUrls.Count > 0)
        {
            int updatedCount = 0;
            var errors = new List<string>();

            foreach (var url in config.SignatureFeedUrls)
            {
                if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) ||
                    (uri.Scheme != Uri.UriSchemeHttps && uri.Scheme != Uri.UriSchemeHttp))
                {
                    errors.Add($"Invalid feed URL: {url}");
                    continue;
                }

                try
                {
                    using var response = await SharedHttp.GetAsync(uri, cancellationToken).ConfigureAwait(false);
                    response.EnsureSuccessStatusCode();
                    var bytes = await response.Content.ReadAsByteArrayAsync(cancellationToken).ConfigureAwait(false);

                    var fileName = Path.GetFileName(uri.AbsolutePath);
                    if (string.IsNullOrWhiteSpace(fileName))
                    {
                        fileName = $"feed-{ComputeShortHash(url)}.hsb";
                    }

                    var targetPath = Path.Combine(_signaturesDir, fileName);
                    var tmpPath = targetPath + ".tmp";
                    await File.WriteAllBytesAsync(tmpPath, bytes, cancellationToken).ConfigureAwait(false);
                    File.Move(tmpPath, targetPath, overwrite: true);
                    updatedCount++;
                }
                catch (Exception ex)
                {
                    errors.Add($"{url}: {ex.Message}");
                }
            }

            if (updatedCount > 0)
            {
                UpdateManifestTimestamp();
                var info = _engine.ReloadSignatures();
                return new SignatureUpdateResult(
                    true,
                    $"Updated {updatedCount} signature feed file(s)." + (errors.Count > 0 ? $" Warnings: {string.Join("; ", errors)}" : ""),
                    info.DatabaseVersion,
                    info.TotalSignatures,
                    "HTTPS Signature Feed");
            }

            var fallbackInfo = _engine.ReloadSignatures();
            return new SignatureUpdateResult(
                false,
                $"Feed update failed: {string.Join("; ", errors)}",
                fallbackInfo.DatabaseVersion,
                fallbackInfo.TotalSignatures,
                "HTTPS Signature Feed");
        }

        // 3. Reload local signature directory and verify integrity
        var localInfo = _engine.ReloadSignatures();
        return new SignatureUpdateResult(
            localInfo.LoadedFileCount > 0,
            localInfo.LoadedFileCount > 0
                ? "Verified and reloaded local ClamAV-format signature database. Install official ClamAV (freshclam.exe) or configure an HTTPS feed URL for online delta updates."
                : "No signature files found in signatures directory.",
            localInfo.DatabaseVersion,
            localInfo.TotalSignatures,
            "Local Signature Store");
    }

    public SignatureUpdateResult ImportLocalSignatureFile(string sourceFilePath)
    {
        if (!File.Exists(sourceFilePath))
        {
            var cur = _engine.GetDatabaseInfo();
            return new SignatureUpdateResult(false, "Selected signature file does not exist.", cur.DatabaseVersion, cur.TotalSignatures, "Local Import");
        }

        var ext = Path.GetExtension(sourceFilePath).ToLowerInvariant();
        if (ext is not (".hsb" or ".hdb" or ".ndb" or ".cvd" or ".cld"))
        {
            var cur = _engine.GetDatabaseInfo();
            return new SignatureUpdateResult(false, $"Unsupported signature format '{ext}'. Supported: .hsb, .hdb, .ndb, .cvd, .cld.", cur.DatabaseVersion, cur.TotalSignatures, "Local Import");
        }

        Directory.CreateDirectory(_signaturesDir);
        var destPath = Path.Combine(_signaturesDir, Path.GetFileName(sourceFilePath));
        File.Copy(sourceFilePath, destPath, overwrite: true);
        UpdateManifestTimestamp();
        var info = _engine.ReloadSignatures();

        return new SignatureUpdateResult(
            true,
            $"Imported '{Path.GetFileName(sourceFilePath)}' successfully.",
            info.DatabaseVersion,
            info.TotalSignatures,
            "Local Import");
    }

    private async Task<SignatureUpdateResult> RunFreshClamAsync(string freshClamPath, CancellationToken cancellationToken)
    {
        try
        {
            string confPath = Path.Combine(_signaturesDir, "freshclam.conf");
            string confContent = $"""
                DatabaseMirror database.clamav.net
                DatabaseDirectory "{_signaturesDir}"
                Checks 24
                ConnectTimeout 20
                ReceiveTimeout 60
                """;
            await File.WriteAllTextAsync(confPath, confContent, cancellationToken).ConfigureAwait(false);

            var psi = new ProcessStartInfo
            {
                FileName = freshClamPath,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true
            };
            psi.ArgumentList.Add("--config-file");
            psi.ArgumentList.Add(confPath);

            using var proc = Process.Start(psi);
            if (proc is null)
            {
                var info = _engine.GetDatabaseInfo();
                return new SignatureUpdateResult(false, "Failed to start freshclam.exe", info.DatabaseVersion, info.TotalSignatures, "ClamAV freshclam");
            }

            var stdout = await proc.StandardOutput.ReadToEndAsync(cancellationToken).ConfigureAwait(false);
            var stderr = await proc.StandardError.ReadToEndAsync(cancellationToken).ConfigureAwait(false);
            await proc.WaitForExitAsync(cancellationToken).ConfigureAwait(false);

            var reloaded = _engine.ReloadSignatures();
            if (proc.ExitCode == 0)
            {
                return new SignatureUpdateResult(
                    true,
                    string.IsNullOrWhiteSpace(stdout) ? "ClamAV signatures are up to date." : stdout.Trim(),
                    reloaded.DatabaseVersion,
                    reloaded.TotalSignatures,
                    "ClamAV freshclam");
            }

            return new SignatureUpdateResult(
                false,
                $"freshclam exited with code {proc.ExitCode}: {(string.IsNullOrWhiteSpace(stderr) ? stdout : stderr).Trim()}",
                reloaded.DatabaseVersion,
                reloaded.TotalSignatures,
                "ClamAV freshclam");
        }
        catch (Exception ex)
        {
            var info = _engine.GetDatabaseInfo();
            return new SignatureUpdateResult(false, ex.Message, info.DatabaseVersion, info.TotalSignatures, "ClamAV freshclam");
        }
    }

    private void UpdateManifestTimestamp()
    {
        try
        {
            var manifestPath = Path.Combine(_signaturesDir, "manifest.json");
            var obj = new
            {
                databaseVersion = DateTime.UtcNow.ToString("yyyy.MM.dd.HHmm"),
                publishedUtc = DateTimeOffset.UtcNow,
                engineFormat = "ClamAV-Compatible (HDB/HSB/NDB/CVD)",
                files = Directory.EnumerateFiles(_signaturesDir)
                    .Select(Path.GetFileName)
                    .Where(n => n is not null && !n.Equals("manifest.json", StringComparison.OrdinalIgnoreCase) && !n.Equals("freshclam.conf", StringComparison.OrdinalIgnoreCase))
                    .OrderBy(n => n)
                    .ToArray()
            };
            var json = JsonSerializer.Serialize(obj, new JsonSerializerOptions { WriteIndented = true });
            File.WriteAllText(manifestPath, json);
        }
        catch
        {
            // Ignore manifest write failure
        }
    }

    private static string ComputeShortHash(string text)
    {
        var hash = SHA256.HashData(System.Text.Encoding.UTF8.GetBytes(text));
        return Convert.ToHexString(hash)[..8].ToLowerInvariant();
    }
}
