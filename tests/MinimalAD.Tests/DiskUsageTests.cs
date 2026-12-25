using System.Runtime.InteropServices;
using MinimalAD.Core.DiskUsage;
using Xunit;

namespace MinimalAD.Tests;

/// <summary>Everything is created and deleted inside a folder made for the test.</summary>
public sealed class DiskUsageTests : IDisposable
{
    private readonly string _base = DirectoryReader.Resolve(
        Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "minimalad-disk-" + Guid.NewGuid().ToString("N"))).FullName);
    private readonly string _root;
    private readonly string _outside;

    public DiskUsageTests()
    {
        _root = Directory.CreateDirectory(Path.Combine(_base, "root")).FullName;
        _outside = Directory.CreateDirectory(Path.Combine(_base, "outside")).FullName;
    }

    public void Dispose()
    {
        DiskDeletion.Delete(_base);
        Assert.False(Directory.Exists(_base));
    }

    private string CreateFile(string relative, int size)
    {
        string path = Path.Combine(_root, relative);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllBytes(path, new byte[size]);
        return path;
    }

    private void CreateJunction(string name, string target)
    {
        using var process = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("cmd.exe", $"/c mklink /J \"{Path.Combine(_root, name)}\" \"{target}\"")
        {
            CreateNoWindow = true
        })!;
        process.WaitForExit();
        Assert.Equal(0, process.ExitCode);
    }

    private static int Find(DiskScanTree tree, string relative)
    {
        int index = DiskScanTree.Root;
        foreach (string name in relative.Split('\\'))
        {
            index = tree.Children(index, DiskSort.Name, true).Single(i => tree.NameOf(i) == name);
        }
        return index;
    }

    [Theory]
    [InlineData("movie.MP4", ".mp4")]
    [InlineData("archive.tar.gz", ".gz")]
    [InlineData(".VolumeIcon.icns", ".icns")]
    [InlineData(".gitignore", "")]
    [InlineData("Makefile", "")]
    [InlineData("trailing.", "")]
    [InlineData("1. first chapter", "")]
    [InlineData("name.averyveryverylongending", "")]
    public void ExtensionFrom_ReadsTheEnding(string name, string expected) =>
        Assert.Equal(expected, DiskScanTree.ExtensionFrom(name));

    [Fact]
    public void Scan_CountsHardLinksOnceAndDoesNotFollowLinks()
    {
        string video = CreateFile(@"Videos\clip.mp4", 65536);
        CreateFile(@"Videos\readme", 8192);
        CreateFile(@"Archives\backup.zip", 16384);
        Assert.True(CreateHardLinkW(Path.Combine(_root, @"Archives\clip2.mp4"), video, 0));
        File.WriteAllBytes(Path.Combine(_outside, "huge.iso"), new byte[131072]);
        CreateJunction("link", _outside);

        var tree = DiskUsageScanner.Scan(_root);

        Assert.Equal(_root, tree.RootPath);
        Assert.False(tree.WasCancelled);
        Assert.Equal(0, tree.IssueCount);
        var root = tree[DiskScanTree.Root];
        Assert.Equal(65536 + 8192 + 16384, root.Size);
        Assert.InRange(root.Allocated, root.Size, root.Size + 4 * 65536);
        Assert.Equal(4, root.Files);
        Assert.Equal(4, root.Folders); // The root, Videos, Archives and the link.
        int link = Find(tree, "link");
        Assert.True(tree[link].IsLink);
        Assert.False(tree.HasChildren(link));

        var types = tree.FileTypes(DiskScanTree.Root);
        Assert.Equal([".mp4", ".zip", ""], types.Select(t => t.Extension));
        Assert.Equal(2, types[0].Files);
        Assert.Equal(100, types.Sum(t => t.Percent), 3);

        var largest = tree.LargestFiles(DiskScanTree.Root);
        Assert.Equal(65536, tree[largest[0]].Size);
        Assert.Equal(["backup.zip"], tree.LargestFiles(DiskScanTree.Root, ".zip").Select(i => tree.NameOf(i)));
        Assert.Equal(["readme"], tree.LargestFiles(DiskScanTree.Root, "").Select(i => tree.NameOf(i)));
        Assert.Equal(["backup.zip"], tree.LargestFiles(DiskScanTree.Root, search: "BACK").Select(i => tree.NameOf(i)));
        Assert.Empty(tree.LargestFiles(DiskScanTree.Root, ".none"));
        Assert.Equal(largest.Take(2), tree.LargestFiles(DiskScanTree.Root, limit: 2));
        Assert.Equal(Path.Combine(_root, @"Archives\backup.zip"), tree.PathOf(Find(tree, @"Archives\backup.zip")));
    }

    [Fact]
    public void Tree_UpdatesTotalsAfterDeletingAndRescanning()
    {
        string zip = CreateFile(@"a\b\old.zip", 16384);
        CreateFile(@"a\keep.txt", 8192);
        CreateFile("top.bin", 8192);
        var tree = DiskUsageScanner.Scan(_root);

        int index = Find(tree, @"a\b\old.zip");
        tree.Remove(index);
        tree.Remove(index);
        Assert.False(tree.Exists(index));
        Assert.Equal(16384, tree[DiskScanTree.Root].Size);
        Assert.Equal(2, tree[DiskScanTree.Root].Files);
        Assert.False(tree.HasChildren(Find(tree, @"a\b")));

        File.Delete(zip);
        CreateFile(@"a\b\c\new.dat", 32768);
        int folder = Find(tree, "a");
        int old = Find(tree, @"a\keep.txt");
        tree.Replace(folder, DiskUsageScanner.Scan(tree.PathOf(folder)));

        Assert.False(tree.Exists(old));
        Assert.Equal(8192 + 8192 + 32768, tree[DiskScanTree.Root].Size);
        Assert.Equal(3, tree[DiskScanTree.Root].Files);
        Assert.Equal(4, tree[DiskScanTree.Root].Folders);
        int added = Find(tree, @"a\b\c\new.dat");
        Assert.Equal(Path.Combine(_root, @"a\b\c\new.dat"), tree.PathOf(added));
        Assert.Equal(".dat", tree.ExtensionOf(added));
        Assert.Equal(added, tree.LargestFiles(DiskScanTree.Root)[0]);
        Assert.Equal(".dat", tree.FileTypes(folder)[0].Extension);

        // A folder that becomes empty.
        DiskDeletion.Delete(Path.Combine(_root, @"a\b"));
        File.Delete(Path.Combine(_root, @"a\keep.txt"));
        tree.Replace(folder, DiskUsageScanner.Scan(tree.PathOf(folder)));
        Assert.False(tree.HasChildren(folder));
        Assert.Equal(8192, tree[DiskScanTree.Root].Size);
    }

    [Fact]
    public void Search_ShowsMatchesWithTheirFolders()
    {
        CreateFile(@"a\b\Report.pdf", 10);
        CreateFile(@"a\other.txt", 10);
        CreateFile(@"reports\inside.txt", 10);
        var tree = DiskUsageScanner.Scan(_root);
        var show = tree.Search("report");
        Assert.True(show[Find(tree, "a")]);
        Assert.True(show[Find(tree, @"a\b\Report.pdf")]);
        Assert.False(show[Find(tree, @"a\other.txt")]);
        Assert.True(show[Find(tree, @"reports\inside.txt")]);
    }

    [Fact]
    public void Names_ComeBackExactly()
    {
        // The last one is not valid Unicode, but Windows allows it.
        string[] names = ["plain.txt", "\u00E9t\u00E9\u00FF.txt", "\u786C\u76D8.txt", "\uD83D\uDE00.txt", "broken\uD800.txt"];
        foreach (string name in names)
        {
            CreateFile(@"names\" + name, 10);
        }
        for (int i = 0; i < 9000; i++)
        {
            File.Create(Path.Combine(_root, $"file {i} with a name that fills more than one block.txt")).Dispose();
        }
        var tree = DiskUsageScanner.Scan(_root);
        int folder = Find(tree, "names");
        tree.Replace(folder, DiskUsageScanner.Scan(tree.PathOf(folder)));
        Assert.Equal(names.Order(StringComparer.Ordinal), tree.Children(folder, DiskSort.Name, true).Select(tree.NameOf).Order(StringComparer.Ordinal));
        Assert.All(tree.Children(folder, DiskSort.Name, true), i => Assert.True(File.Exists(tree.PathOf(i))));
        Assert.Equal(9005, tree[DiskScanTree.Root].Files);
        Assert.Equal(9000, tree.Children(DiskScanTree.Root, DiskSort.Name, true).Select(tree.NameOf).Count(n => n.StartsWith("file ")));
    }

    [Fact]
    public void Scan_StopsWhenCancelledAndReportsMissingFolders()
    {
        CreateFile("file.txt", 10);
        Assert.True(DiskUsageScanner.Scan(_root, token: new CancellationToken(true)).WasCancelled);

        var missing = DiskUsageScanner.Scan(Path.Combine(_root, "missing"));
        Assert.Equal(1, missing.IssueCount);
        Assert.False(missing.HasChildren(DiskScanTree.Root));
    }

    [Fact]
    public void IsProtected_CoversWindowsAndTheProfile()
    {
        string windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        string programs = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        string drive = Path.GetPathRoot(windows)!;
        foreach (string path in new[]
                 {
                     drive, windows, windows.ToUpperInvariant(), Path.Combine(windows, @"Temp\x"), profile, Path.GetDirectoryName(profile)!,
                     programs, Path.Combine(profile, "AppData"), Path.Combine(profile, @"AppData\Local"),
                     drive + "pagefile.sys", @"D:\$RECYCLE.BIN\S-1-5-21", @"D:\"
                 })
        {
            Assert.True(DiskDeletion.IsProtected(path), path);
        }
        foreach (string path in new[]
                 {
                     windows + ".old", Path.Combine(profile, @"Downloads\huge.iso"), Path.Combine(programs, "Old program"),
                     Path.Combine(profile, @"AppData\Local\Old program"), @"D:\Backup"
                 })
        {
            Assert.False(DiskDeletion.IsProtected(path), path);
        }
        Assert.Equal(DiskDeleteStatus.Protected, DiskDeletion.Delete(Path.Combine(windows, "minimalad-missing")).Status);
        Assert.Equal(DiskDeleteStatus.Protected, DiskDeletion.Recycle(Path.Combine(windows, "minimalad-missing"), 0).Status);
    }

    [Fact]
    public void Delete_RemovesReadOnlyFilesAndLinksButNotTheirTargets()
    {
        string precious = Path.Combine(_outside, "precious.txt");
        File.WriteAllText(precious, "keep");
        string readOnly = CreateFile(@"folder\sub\readonly.txt", 10);
        File.SetAttributes(readOnly, FileAttributes.ReadOnly);
        CreateJunction(@"folder\link", _outside);
        CreateJunction("link", _outside);

        Assert.Equal(DiskDeleteStatus.Deleted, DiskDeletion.Delete(Path.Combine(_root, "folder")).Status);
        Assert.Equal(DiskDeleteStatus.Deleted, DiskDeletion.Delete(Path.Combine(_root, "link")).Status);
        Assert.Equal(DiskDeleteStatus.Deleted, DiskDeletion.Delete(Path.Combine(_root, "missing")).Status);
        Assert.Empty(Directory.EnumerateFileSystemEntries(_root));
        Assert.Equal("keep", File.ReadAllText(precious));
    }

    [Fact]
    public void Delete_ReportsFilesInUse()
    {
        string used = CreateFile(@"folder\used.txt", 10);
        string free = CreateFile(@"folder\free.txt", 10);
        using (File.Open(used, FileMode.Open, FileAccess.Read, FileShare.None))
        {
            var result = DiskDeletion.Delete(Path.Combine(_root, "folder"));
            Assert.Equal(DiskDeleteStatus.Failed, result.Status);
            Assert.Contains("used.txt", result.Message);
        }
        Assert.True(File.Exists(used));
        Assert.False(File.Exists(free));
    }

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLinkW(string link, string file, nint security);
}
