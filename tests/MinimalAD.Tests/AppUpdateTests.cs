using System.Security.Cryptography;
using MinimalAD.Core.Update;
using Xunit;

namespace MinimalAD.Tests;

public sealed class AppUpdateTests
{
    private const string Url = "https://github.com/xyufr/MinimalAD/releases/download/v1.0.10/MinimalAD.exe";
    private static readonly string Hash = new('a', 64);

    private static string Json(string tag = "v1.0.10", string url = Url, string? digest = null, string name = "MinimalAD.exe") =>
        $$"""{"tag_name":"{{tag}}","assets":[{"name":"{{name}}","size":5,"digest":"{{digest ?? "sha256:" + Hash}}","browser_download_url":"{{url}}"}]}""";

    [Fact]
    public void Parse_ReturnsNewerRelease()
    {
        var release = AppRelease.Parse(Json(), new Version(1, 0, 9, 0));
        Assert.Equal(new AppRelease(new Version(1, 0, 10), new Uri(Url), 5, Hash), release);
    }

    [Theory]
    [InlineData("v1.0.2")]
    [InlineData("v1.0.1")]
    public void Parse_IgnoresSameOrOlderRelease(string tag) =>
        Assert.Null(AppRelease.Parse(Json(tag), new Version(1, 0, 2, 0)));

    [Fact]
    public void Parse_RejectsReleasesThatCannotBeVerified()
    {
        var current = new Version(1, 0, 2, 0);
        foreach (string json in new[]
                 {
                     Json(url: "https://example.com/MinimalAD.exe"), Json(digest: ""), Json(digest: "md5:abc"),
                     Json(name: "Other.exe"), Json(tag: "latest"), "{}", "[]", "not json",
                     Json().Replace("\"sha256:" + Hash + "\"", "null")
                 })
        {
            Assert.Throws<InvalidDataException>(() => AppRelease.Parse(json, current));
        }
    }

    [Fact]
    public async Task OpenVerified_RejectsWrongContent_AndLocksTheFile()
    {
        string path = Path.GetTempFileName();
        try
        {
            await File.WriteAllTextAsync(path, "hello");
            await Assert.ThrowsAsync<InvalidDataException>(() => AppUpdater.OpenVerifiedAsync(path, Hash));

            string hash = Convert.ToHexString(SHA256.HashData("hello"u8)).ToLowerInvariant();
            await using (await AppUpdater.OpenVerifiedAsync(path, hash))
            {
                Assert.Throws<IOException>(() => File.WriteAllText(path, "changed"));
                Assert.Throws<IOException>(() => File.Delete(path));
            }
        }
        finally
        {
            File.Delete(path);
        }
    }
}
