using System.Formats.Tar;
using System.IO.Compression;
using System.Text;

namespace MinimalAD.Core.Engine;

public sealed record HashSignature(string HashHex, long? ExpectedFileSize, string ThreatName);

public sealed record BytePatternSignature(
    string ThreatName,
    int TargetType,
    long? FixedOffset,
    byte[] PatternBytes,
    byte[] MaskBytes);

/// <summary>
/// Loads and indexes industry-standard ClamAV signature database formats:
/// - .hsb (SHA-256 / SHA-1 + size)
/// - .hdb (MD5 + size)
/// - .ndb (hex body signatures with fixed or wildcard offsets and ?? wildcards)
/// - .cvd / .cld (ClamAV Virus Database containers: 512-byte header + tar.gz payload)
/// </summary>
public sealed class SignatureDatabase
{
    private readonly Dictionary<string, List<HashSignature>> _sha256Index = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, List<HashSignature>> _md5Index = new(StringComparer.OrdinalIgnoreCase);
    private readonly List<BytePatternSignature> _patterns = new();
    private readonly List<string> _loadedFiles = new();
    private int _cvdDeclaredSignatures;

    public string DatabaseVersion { get; private set; } = "0.0.0";
    public DateTimeOffset LoadedUtc { get; private set; } = DateTimeOffset.UtcNow;

    public IReadOnlyDictionary<string, List<HashSignature>> Sha256Index => _sha256Index;
    public IReadOnlyDictionary<string, List<HashSignature>> Md5Index => _md5Index;
    public IReadOnlyList<BytePatternSignature> Patterns => _patterns;
    public int MaxPatternLength { get; private set; }

    public SignatureDatabaseInfo GetInfo() => new(
        DatabaseVersion,
        _sha256Index.Count + _md5Index.Count,
        _patterns.Count,
        _cvdDeclaredSignatures,
        _loadedFiles.Count,
        LoadedUtc,
        _loadedFiles.ToArray());

    public static SignatureDatabase LoadFromDirectory(string directoryPath)
    {
        var db = new SignatureDatabase();
        if (!Directory.Exists(directoryPath))
        {
            return db;
        }

        var versions = new List<string>();
        var manifestPath = Path.Combine(directoryPath, "manifest.json");
        if (File.Exists(manifestPath))
        {
            try
            {
                using var doc = System.Text.Json.JsonDocument.Parse(File.ReadAllText(manifestPath));
                if (doc.RootElement.TryGetProperty("databaseVersion", out var ver) && ver.ValueKind == System.Text.Json.JsonValueKind.String)
                {
                    versions.Add(ver.GetString()!);
                }
            }
            catch
            {
                // Ignore invalid manifest
            }
        }

        foreach (var file in Directory.EnumerateFiles(directoryPath, "*.*", SearchOption.TopDirectoryOnly)
                     .OrderBy(f => f, StringComparer.OrdinalIgnoreCase))
        {
            var ext = Path.GetExtension(file).ToLowerInvariant();
            switch (ext)
            {
                case ".hsb":
                    db.LoadHashFile(file, isSha256: true);
                    break;
                case ".hdb":
                    db.LoadHashFile(file, isSha256: false);
                    break;
                case ".ndb":
                    db.LoadNdbFile(file);
                    break;
                case ".cvd":
                case ".cld":
                    var cvdVer = db.LoadCvdOrCldMetadata(file);
                    if (!string.IsNullOrWhiteSpace(cvdVer))
                    {
                        versions.Add(cvdVer);
                    }
                    break;
            }
        }

        if (versions.Count > 0)
        {
            db.DatabaseVersion = string.Join("+", versions.Distinct(StringComparer.OrdinalIgnoreCase));
        }
        else if (db._loadedFiles.Count > 0)
        {
            var latestWrite = db._loadedFiles
                .Where(File.Exists)
                .Select(f => File.GetLastWriteTimeUtc(f))
                .DefaultIfEmpty(DateTime.UtcNow)
                .Max();
            db.DatabaseVersion = latestWrite.ToString("yyyy.MM.dd.HHmm");
        }

        db.LoadedUtc = DateTimeOffset.UtcNow;
        return db;
    }

    public void LoadHashFile(string filePath, bool isSha256)
    {
        using var reader = new StreamReader(filePath, Encoding.UTF8);
        LoadHashStream(reader, isSha256);
        _loadedFiles.Add(filePath);
    }

    public void LoadHashStream(TextReader reader, bool isSha256)
    {
        string? line;
        while ((line = reader.ReadLine()) is not null)
        {
            line = line.Trim();
            if (line.Length == 0 || line.StartsWith('#'))
            {
                continue;
            }

            var parts = line.Split(':');
            if (parts.Length < 3)
            {
                continue;
            }

            var hash = parts[0].Trim().ToLowerInvariant();
            long? size = parts[1].Trim() == "*" ? null : long.TryParse(parts[1].Trim(), out var parsed) ? parsed : null;
            var name = parts[2].Trim();

            if (string.IsNullOrWhiteSpace(name))
            {
                continue;
            }

            // Route by actual hex length so mixed .hsb files work cleanly
            if (hash.Length == 64 && isSha256)
            {
                AddHash(_sha256Index, hash, new HashSignature(hash, size, name));
            }
            else if (hash.Length == 32)
            {
                AddHash(_md5Index, hash, new HashSignature(hash, size, name));
            }
        }
    }

    public void LoadNdbFile(string filePath)
    {
        using var reader = new StreamReader(filePath, Encoding.UTF8);
        LoadNdbStream(reader);
        _loadedFiles.Add(filePath);
    }

    public void LoadNdbStream(TextReader reader)
    {
        string? line;
        while ((line = reader.ReadLine()) is not null)
        {
            line = line.Trim();
            if (line.Length == 0 || line.StartsWith('#'))
            {
                continue;
            }

            // Format: MalwareName:TargetType:Offset:HexSignature[:MinFL[:MaxFL]]
            var parts = line.Split(':');
            if (parts.Length < 4)
            {
                continue;
            }

            var name = parts[0].Trim();
            if (!int.TryParse(parts[1].Trim(), out int targetType))
            {
                targetType = 0;
            }

            long? fixedOffset = null;
            var offsetText = parts[2].Trim();
            if (offsetText != "*" && long.TryParse(offsetText, out var parsedOffset) && parsedOffset >= 0)
            {
                fixedOffset = parsedOffset;
            }

            var hexSig = parts[3].Trim();
            if (TryParseHexPattern(hexSig, out var bytes, out var mask) && bytes.Length >= 4)
            {
                _patterns.Add(new BytePatternSignature(name, targetType, fixedOffset, bytes, mask));
                if (bytes.Length > MaxPatternLength)
                {
                    MaxPatternLength = bytes.Length;
                }
            }
        }
    }

    /// <summary>
    /// Reads official ClamAV .cvd / .cld 512-byte header metadata and extracts lightweight hash signatures
    /// when a small custom .cvd/.cld archive is supplied. Large official main.cvd/daily.cvd files are
    /// indexed by metadata for ClamAV external engine execution without bloating .NET heap memory.
    /// </summary>
    public string? LoadCvdOrCldMetadata(string filePath)
    {
        try
        {
            using var fs = File.OpenRead(filePath);
            if (fs.Length < 512)
            {
                return null;
            }

            var headerBytes = new byte[512];
            int read = fs.Read(headerBytes, 0, 512);
            if (read < 512)
            {
                return null;
            }

            var headerText = Encoding.ASCII.GetString(headerBytes).TrimEnd('\0', ' ');
            if (!headerText.StartsWith("ClamAV-VDB:", StringComparison.Ordinal))
            {
                return null;
            }

            // ClamAV-VDB:buildtime:version:sigs:flvl:md5:dsig:builder:stime
            var fields = headerText.Split(':');
            string version = fields.Length > 2 ? $"CVD-{fields[2]}" : "CVD";
            if (fields.Length > 3 && int.TryParse(fields[3], out int sigCount))
            {
                _cvdDeclaredSignatures += sigCount;
            }

            // If compact CVD (< 4 MB), also extract embedded .hsb/.hdb/.ndb directly for built-in scanner
            if (fs.Length <= 4 * 1024 * 1024)
            {
                ExtractCompactCvdPayload(fs, Path.GetExtension(filePath).Equals(".cvd", StringComparison.OrdinalIgnoreCase));
            }

            _loadedFiles.Add(filePath);
            return $"{Path.GetFileNameWithoutExtension(filePath)}:{version}";
        }
        catch
        {
            return null;
        }
    }

    private void ExtractCompactCvdPayload(Stream afterHeaderStream, bool isGzipped)
    {
        try
        {
            using Stream tarStream = isGzipped
                ? new GZipStream(afterHeaderStream, CompressionMode.Decompress, leaveOpen: true)
                : afterHeaderStream;

            using var tarReader = new TarReader(tarStream, leaveOpen: true);
            TarEntry? entry;
            while ((entry = tarReader.GetNextEntry()) is not null)
            {
                if (entry.DataStream is null)
                {
                    continue;
                }

                var ext = Path.GetExtension(entry.Name).ToLowerInvariant();
                using var reader = new StreamReader(entry.DataStream, Encoding.UTF8, leaveOpen: true);
                if (ext == ".hsb")
                {
                    LoadHashStream(reader, isSha256: true);
                }
                else if (ext == ".hdb")
                {
                    LoadHashStream(reader, isSha256: false);
                }
                else if (ext == ".ndb")
                {
                    LoadNdbStream(reader);
                }
            }
        }
        catch
        {
            // Non-fatal if container uses non-standard compression
        }
    }

    private static void AddHash(Dictionary<string, List<HashSignature>> dict, string hash, HashSignature sig)
    {
        if (!dict.TryGetValue(hash, out var list))
        {
            list = new List<HashSignature>(1);
            dict[hash] = list;
        }
        list.Add(sig);
    }

    private static bool TryParseHexPattern(string hex, out byte[] pattern, out byte[] mask)
    {
        pattern = Array.Empty<byte>();
        mask = Array.Empty<byte>();

        // Skip advanced ClamAV regex/subsignature syntax ({n-m}, *, (), []) for the lightweight engine
        if (string.IsNullOrWhiteSpace(hex) || (hex.Length % 2) != 0 ||
            hex.IndexOfAny(new[] { '*', '{', '}', '(', ')', '[', ']', '|' }) >= 0)
        {
            return false;
        }

        int len = hex.Length / 2;
        var p = new byte[len];
        var m = new byte[len];

        for (int i = 0; i < len; i++)
        {
            char hi = hex[i * 2];
            char lo = hex[i * 2 + 1];

            if (hi == '?' && lo == '?')
            {
                p[i] = 0;
                m[i] = 0;
                continue;
            }

            if (!TryHexNibble(hi, out int hiVal) || !TryHexNibble(lo, out int loVal))
            {
                return false;
            }

            p[i] = (byte)((hiVal << 4) | loVal);
            m[i] = 0xFF;
        }

        pattern = p;
        mask = m;
        return true;
    }

    private static bool TryHexNibble(char c, out int value)
    {
        if (c >= '0' && c <= '9') { value = c - '0'; return true; }
        if (c >= 'a' && c <= 'f') { value = c - 'a' + 10; return true; }
        if (c >= 'A' && c <= 'F') { value = c - 'A' + 10; return true; }
        value = 0;
        return false;
    }
}
