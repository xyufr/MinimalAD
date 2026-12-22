using System.Text.Json;

namespace MinimalAD.Core.Protection;

public sealed record QuarantineItem(
    string Id,
    string OriginalPath,
    string ThreatName,
    long OriginalSize,
    DateTimeOffset QuarantinedUtc,
    string VaultFilePath);

/// <summary>
/// Safely isolates detected malicious files into a dedicated vault directory using XOR obfuscation
/// so quarantined payloads cannot be executed accidentally.
/// </summary>
public sealed class QuarantineManager
{
    private const byte ObfuscationKey = 0x5A;
    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true };
    private readonly string _quarantineDir;

    public QuarantineManager(string quarantineDir)
    {
        _quarantineDir = quarantineDir;
    }

    public string QuarantineDirectory => _quarantineDir;

    public QuarantineItem QuarantineFile(string filePath, string threatName)
    {
        Directory.CreateDirectory(_quarantineDir);

        var fullPath = Path.GetFullPath(filePath);
        var info = new FileInfo(fullPath);
        if (!info.Exists)
        {
            throw new FileNotFoundException("Cannot quarantine missing file.", fullPath);
        }

        string id = Guid.NewGuid().ToString("N");
        string vaultPath = Path.Combine(_quarantineDir, $"{id}.madq");
        string metaPath = Path.Combine(_quarantineDir, $"{id}.meta.json");

        TransformCopy(fullPath, vaultPath);
        File.Delete(fullPath);

        var item = new QuarantineItem(
            id,
            fullPath,
            threatName,
            info.Length,
            DateTimeOffset.UtcNow,
            vaultPath);

        File.WriteAllText(metaPath, JsonSerializer.Serialize(item, JsonOptions));
        return item;
    }

    public IReadOnlyList<QuarantineItem> ListItems()
    {
        if (!Directory.Exists(_quarantineDir))
        {
            return Array.Empty<QuarantineItem>();
        }

        var items = new List<QuarantineItem>();
        foreach (var metaFile in Directory.EnumerateFiles(_quarantineDir, "*.meta.json"))
        {
            try
            {
                var item = JsonSerializer.Deserialize<QuarantineItem>(File.ReadAllText(metaFile));
                if (item is not null && File.Exists(item.VaultFilePath))
                {
                    items.Add(item);
                }
            }
            catch
            {
                // Skip corrupted metadata file
            }
        }

        return items.OrderByDescending(x => x.QuarantinedUtc).ToList();
    }

    public bool Restore(string quarantineId, string? overrideDestinationPath = null)
    {
        string metaPath = Path.Combine(_quarantineDir, $"{quarantineId}.meta.json");
        if (!File.Exists(metaPath))
        {
            return false;
        }

        var item = JsonSerializer.Deserialize<QuarantineItem>(File.ReadAllText(metaPath));
        if (item is null || !File.Exists(item.VaultFilePath))
        {
            return false;
        }

        string targetPath = overrideDestinationPath ?? item.OriginalPath;
        var dir = Path.GetDirectoryName(targetPath);
        if (!string.IsNullOrWhiteSpace(dir))
        {
            Directory.CreateDirectory(dir);
        }

        TransformCopy(item.VaultFilePath, targetPath);
        Delete(quarantineId);
        return true;
    }

    public bool Delete(string quarantineId)
    {
        string vaultPath = Path.Combine(_quarantineDir, $"{quarantineId}.madq");
        string metaPath = Path.Combine(_quarantineDir, $"{quarantineId}.meta.json");
        bool removed = false;

        if (File.Exists(vaultPath))
        {
            File.Delete(vaultPath);
            removed = true;
        }

        if (File.Exists(metaPath))
        {
            File.Delete(metaPath);
            removed = true;
        }

        return removed;
    }

    private static void TransformCopy(string sourcePath, string destinationPath)
    {
        using var src = new FileStream(sourcePath, FileMode.Open, FileAccess.Read, FileShare.Read);
        using var dst = new FileStream(destinationPath, FileMode.Create, FileAccess.Write, FileShare.None);
        var buffer = new byte[64 * 1024];
        int read;
        while ((read = src.Read(buffer, 0, buffer.Length)) > 0)
        {
            for (int i = 0; i < read; i++)
            {
                buffer[i] ^= ObfuscationKey;
            }
            dst.Write(buffer, 0, read);
        }
    }
}
