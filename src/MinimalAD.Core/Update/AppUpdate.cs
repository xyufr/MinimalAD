using System.Net.Http;
using System.Security.Cryptography;
using System.Text.Json;

namespace MinimalAD.Core.Update;

/// <summary>A published MinimalAD.exe that is newer than the running one.</summary>
public sealed record AppRelease(Version Version, Uri DownloadUrl, long Size, string Sha256)
{
    private const string AssetName = "MinimalAD.exe";

    /// <summary>
    /// Reads the answer of the GitHub "latest release" API. Null when it is not newer than <paramref name="current"/>.
    /// </summary>
    /// <exception cref="InvalidDataException">The release cannot be installed safely.</exception>
    public static AppRelease? Parse(string json, Version current)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            var root = document.RootElement;
            string tag = root.GetProperty("tag_name").GetString() ?? "";
            if (!Version.TryParse(tag.TrimStart('v'), out var version))
            {
                throw new InvalidDataException($"Unknown version: {tag}");
            }
            if (Normalize(version) <= Normalize(current))
            {
                return null;
            }

            foreach (var asset in root.GetProperty("assets").EnumerateArray())
            {
                if (asset.GetProperty("name").GetString() != AssetName)
                {
                    continue;
                }
                string url = asset.GetProperty("browser_download_url").GetString() ?? "";
                string digest = asset.GetProperty("digest").GetString() ?? "";
                if (!url.StartsWith(AppUpdater.DownloadRoot, StringComparison.Ordinal) ||
                    !digest.StartsWith("sha256:", StringComparison.Ordinal) || digest.Length != 7 + 64)
                {
                    break;
                }
                return new AppRelease(version, new Uri(url), asset.GetProperty("size").GetInt64(), digest[7..]);
            }
            throw new InvalidDataException($"Release {tag} has no verifiable {AssetName}.");
        }
        catch (Exception ex) when (ex is JsonException or KeyNotFoundException or InvalidOperationException)
        {
            throw new InvalidDataException("Unexpected answer from GitHub.", ex);
        }
    }

    // 1.0.2 and 1.0.2.0 are the same version, but System.Version orders them differently.
    private static Version Normalize(Version v) => new(v.Major, v.Minor, Math.Max(v.Build, 0), Math.Max(v.Revision, 0));
}

/// <summary>Finds and downloads new versions from the GitHub releases of this project.</summary>
public static class AppUpdater
{
    internal const string DownloadRoot = "https://github.com/xyufr/MinimalAD/releases/download/";
    private const string LatestReleaseUrl = "https://api.github.com/repos/xyufr/MinimalAD/releases/latest";

    private static readonly HttpClient Http = CreateClient();

    private static HttpClient CreateClient()
    {
        var client = new HttpClient { Timeout = Timeout.InfiniteTimeSpan };
        // GitHub rejects requests without a user agent.
        client.DefaultRequestHeaders.UserAgent.ParseAdd("MinimalAD");
        return client;
    }

    public static async Task<AppRelease?> CheckAsync(Version current)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        string json = await Http.GetStringAsync(LatestReleaseUrl, timeout.Token).ConfigureAwait(false);
        return AppRelease.Parse(json, current);
    }

    /// <summary>
    /// Downloads and verifies the program. The returned stream keeps the file locked against changes; hold it until
    /// the file has been started, so that nothing can replace it between the check and the administrator prompt.
    /// </summary>
    public static async Task<FileStream> DownloadAsync(AppRelease release, string path, IProgress<int> progress)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(15));
        using (var response = await Http.GetAsync(release.DownloadUrl, HttpCompletionOption.ResponseHeadersRead, timeout.Token).ConfigureAwait(false))
        {
            response.EnsureSuccessStatusCode();
            await using var source = await response.Content.ReadAsStreamAsync(timeout.Token).ConfigureAwait(false);
            await using var target = new FileStream(path, FileMode.Create, FileAccess.Write, FileShare.None);
            var buffer = new byte[81920];
            long total = 0;
            int read;
            while ((read = await source.ReadAsync(buffer, timeout.Token).ConfigureAwait(false)) > 0)
            {
                total += read;
                if (total > release.Size)
                {
                    break;
                }
                await target.WriteAsync(buffer.AsMemory(0, read), timeout.Token).ConfigureAwait(false);
                progress.Report((int)(total * 100 / release.Size));
            }
        }
        return await OpenVerifiedAsync(path, release.Sha256).ConfigureAwait(false);
    }

    /// <summary>Opens the file for reading, blocks changes to it and checks its content.</summary>
    public static async Task<FileStream> OpenVerifiedAsync(string path, string sha256)
    {
        var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
        try
        {
            string actual = Convert.ToHexString(await SHA256.HashDataAsync(file).ConfigureAwait(false));
            if (!actual.Equals(sha256, StringComparison.OrdinalIgnoreCase))
            {
                throw new InvalidDataException("The downloaded file does not match the published SHA-256.");
            }
            return file;
        }
        catch
        {
            await file.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }
}
