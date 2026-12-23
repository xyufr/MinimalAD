using System.Buffers;
using System.Diagnostics;
using System.Security.Cryptography;

namespace MinimalAD.Core.Engine;

/// <summary>
/// Ultra-lightweight streaming antivirus engine supporting real ClamAV signature formats
/// (.hsb SHA-256, .hdb MD5, .ndb hex byte patterns). Uses pooled buffers and IncrementalHash
/// to keep heap allocations minimal and idle memory well under 20 MB.
/// </summary>
public sealed class BuiltinClamFormatEngine : IAntivirusEngine
{
    private const int ChunkSize = 64 * 1024;
    private volatile SignatureDatabase _database;

    public BuiltinClamFormatEngine(SignatureDatabase database)
    {
        _database = database ?? throw new ArgumentNullException(nameof(database));
    }

    public string EngineName => "MinimalAD Clam-Format Engine";
    public bool IsAvailable => true;
    public string DatabaseVersion => _database.DatabaseVersion;
    public SignatureDatabase Database => _database;

    public void ReloadDatabase(SignatureDatabase newDatabase)
    {
        _database = newDatabase ?? throw new ArgumentNullException(nameof(newDatabase));
    }

    public async Task<ScanResult> ScanFileAsync(string filePath, CancellationToken cancellationToken = default)
    {
        var sw = Stopwatch.StartNew();
        try
        {
            if (!File.Exists(filePath))
            {
                return new ScanResult(filePath, ScanVerdict.Skipped, null, EngineName, sw.Elapsed, Detail: "File not found");
            }

            await using var fs = new FileStream(
                filePath,
                FileMode.Open,
                FileAccess.Read,
                FileShare.ReadWrite | FileShare.Delete,
                bufferSize: ChunkSize,
                useAsync: true);

            return await ScanStreamAsync(fs, filePath, cancellationToken).ConfigureAwait(false);
        }
        catch (UnauthorizedAccessException ex)
        {
            return new ScanResult(filePath, ScanVerdict.Skipped, null, EngineName, sw.Elapsed, Detail: $"Access denied: {ex.Message}");
        }
        catch (IOException ex)
        {
            return new ScanResult(filePath, ScanVerdict.Skipped, null, EngineName, sw.Elapsed, Detail: $"File locked or unavailable: {ex.Message}");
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
        var sw = Stopwatch.StartNew();
        var db = _database;

        bool needSha256 = db.Sha256Index.Count > 0;
        bool needMd5 = db.Md5Index.Count > 0;
        bool needPatterns = db.Patterns.Count > 0;

        using var sha256 = needSha256 ? IncrementalHash.CreateHash(HashAlgorithmName.SHA256) : null;
        using var md5 = needMd5 ? IncrementalHash.CreateHash(HashAlgorithmName.MD5) : null;

        int maxPatternLen = needPatterns ? db.MaxPatternLength : 0;
        int overlapLen = maxPatternLen > 1 ? maxPatternLen - 1 : 0;

        byte[] readBuffer = ArrayPool<byte>.Shared.Rent(ChunkSize);
        byte[]? windowBuffer = needPatterns ? ArrayPool<byte>.Shared.Rent(ChunkSize + overlapLen) : null;

        try
        {
            long totalBytesRead = 0;
            int carryLen = 0;
            string? patternMatch = null;

            while (true)
            {
                cancellationToken.ThrowIfCancellationRequested();
                int bytesRead = await stream.ReadAsync(readBuffer.AsMemory(0, ChunkSize), cancellationToken).ConfigureAwait(false);
                if (bytesRead == 0)
                {
                    break;
                }

                sha256?.AppendData(readBuffer, 0, bytesRead);
                md5?.AppendData(readBuffer, 0, bytesRead);

                if (patternMatch is null && windowBuffer is not null)
                {
                    Buffer.BlockCopy(readBuffer, 0, windowBuffer, carryLen, bytesRead);
                    int windowLen = carryLen + bytesRead;
                    long windowStartFileOffset = totalBytesRead - carryLen;

                    patternMatch = MatchPatternsInWindow(db.Patterns, windowBuffer.AsSpan(0, windowLen), windowStartFileOffset);

                    if (overlapLen > 0)
                    {
                        int nextCarry = Math.Min(overlapLen, windowLen);
                        Buffer.BlockCopy(windowBuffer, windowLen - nextCarry, windowBuffer, 0, nextCarry);
                        carryLen = nextCarry;
                    }
                }

                totalBytesRead += bytesRead;
            }

            // Priority 1: Exact SHA-256 (.hsb) hash match
            if (sha256 is not null)
            {
                string sha256Hex = FinalizeHashHex(sha256, 32);
                if (TryMatchHash(db.Sha256Index, sha256Hex, totalBytesRead, out var shaThreat))
                {
                    return new ScanResult(virtualName, ScanVerdict.MalwareDetected, shaThreat, EngineName, sw.Elapsed, Detail: $"SHA-256 match ({sha256Hex[..12].ToLowerInvariant()}...)");
                }
            }

            // Priority 2: Exact MD5 (.hdb) hash match
            if (md5 is not null)
            {
                string md5Hex = FinalizeHashHex(md5, 16);
                if (TryMatchHash(db.Md5Index, md5Hex, totalBytesRead, out var md5Threat))
                {
                    return new ScanResult(virtualName, ScanVerdict.MalwareDetected, md5Threat, EngineName, sw.Elapsed, Detail: $"MD5 match ({md5Hex[..12].ToLowerInvariant()}...)");
                }
            }

            // Priority 3: ClamAV .ndb byte-pattern match
            if (patternMatch is not null)
            {
                return new ScanResult(virtualName, ScanVerdict.MalwareDetected, patternMatch, EngineName, sw.Elapsed, Detail: "ClamAV NDB pattern match");
            }

            return new ScanResult(virtualName, ScanVerdict.Clean, null, EngineName, sw.Elapsed);
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(readBuffer);
            if (windowBuffer is not null)
            {
                ArrayPool<byte>.Shared.Return(windowBuffer);
            }
        }
    }

    private static string FinalizeHashHex(IncrementalHash hash, int byteLength)
    {
        Span<byte> buf = stackalloc byte[byteLength];
        hash.TryGetHashAndReset(buf, out int written);
        return Convert.ToHexString(buf[..written]);
    }

    private static bool TryMatchHash(
        IReadOnlyDictionary<string, List<HashSignature>> index,
        string hashHex,
        long fileSize,
        out string? threatName)
    {
        if (index.TryGetValue(hashHex, out var entries))
        {
            foreach (var sig in entries)
            {
                if (sig.ExpectedFileSize is null || sig.ExpectedFileSize.Value == fileSize)
                {
                    threatName = sig.ThreatName;
                    return true;
                }
            }
        }

        threatName = null;
        return false;
    }

    private static string? MatchPatternsInWindow(
        IReadOnlyList<BytePatternSignature> patterns,
        ReadOnlySpan<byte> window,
        long windowStartOffset)
    {
        foreach (var sig in patterns)
        {
            int pLen = sig.PatternBytes.Length;
            if (pLen == 0 || pLen > window.Length)
            {
                continue;
            }

            if (sig.FixedOffset.HasValue)
            {
                long rel = sig.FixedOffset.Value - windowStartOffset;
                if (rel >= 0 && rel + pLen <= window.Length)
                {
                    if (MatchesAt(window, (int)rel, sig.PatternBytes, sig.MaskBytes))
                    {
                        return sig.ThreatName;
                    }
                }
                continue;
            }

            // Wildcard offset: use Span.IndexOf on the first non-wildcard byte for SIMD-accelerated scanning
            byte anchor = sig.PatternBytes[0];
            bool anchorExact = sig.MaskBytes[0] == 0xFF;

            if (anchorExact)
            {
                int searchPos = 0;
                int lastStart = window.Length - pLen;
                while (searchPos <= lastStart)
                {
                    int idx = window.Slice(searchPos, lastStart - searchPos + 1).IndexOf(anchor);
                    if (idx < 0)
                    {
                        break;
                    }

                    int candidate = searchPos + idx;
                    if (MatchesAt(window, candidate, sig.PatternBytes, sig.MaskBytes))
                    {
                        return sig.ThreatName;
                    }
                    searchPos = candidate + 1;
                }
            }
            else
            {
                int lastStart = window.Length - pLen;
                for (int i = 0; i <= lastStart; i++)
                {
                    if (MatchesAt(window, i, sig.PatternBytes, sig.MaskBytes))
                    {
                        return sig.ThreatName;
                    }
                }
            }
        }

        return null;
    }

    private static bool MatchesAt(ReadOnlySpan<byte> window, int offset, byte[] pattern, byte[] mask)
    {
        for (int i = 0; i < pattern.Length; i++)
        {
            byte m = mask[i];
            if (m != 0 && (window[offset + i] & m) != (pattern[i] & m))
            {
                return false;
            }
        }
        return true;
    }
}
