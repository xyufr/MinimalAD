using System.Diagnostics;
using System.Runtime.InteropServices;
using MinimalAD.Core.Cleanup;
using Xunit;

namespace MinimalAD.Tests;

/// <summary>Everything is deleted inside a folder made for the test. The real categories are only looked at, never cleaned.</summary>
public sealed class CleanupTests : IDisposable
{
    private static readonly TimeSpan Day = TimeSpan.FromDays(1);
    private readonly string _base = Path.Combine(Path.GetTempPath(), "minimalad-cleanup-" + Guid.NewGuid().ToString("N"));
    private readonly string _root;
    private readonly string _outside;

    public CleanupTests()
    {
        _root = Directory.CreateDirectory(Path.Combine(_base, "root")).FullName;
        _outside = Directory.CreateDirectory(Path.Combine(_base, "outside")).FullName;
    }

    public void Dispose()
    {
        // Links first: a recursive delete stumbles over them.
        foreach (var link in new DirectoryInfo(_base).EnumerateDirectories("*", SearchOption.AllDirectories)
                     .Where(d => d.Attributes.HasFlag(FileAttributes.ReparsePoint)).ToList())
        {
            link.Delete();
        }
        foreach (string file in Directory.EnumerateFiles(_base, "*", new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = FileAttributes.ReparsePoint }))
        {
            File.SetAttributes(file, FileAttributes.Normal);
        }
        Directory.Delete(_base, true);
    }

    private static string CreateFile(string path, int size = 10, int ageHours = 72)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllBytes(path, new byte[size]);
        Age(path, ageHours);
        return path;
    }

    private static void Age(string file, int hours = 72)
    {
        File.SetCreationTimeUtc(file, DateTime.UtcNow.AddHours(-hours));
        File.SetLastWriteTimeUtc(file, DateTime.UtcNow.AddHours(-hours));
    }

    /// <summary>Makes the folders under the root old. Adding a file makes its folder new again, so this comes last.</summary>
    private void AgeFolders()
    {
        foreach (string folder in Directory.EnumerateDirectories(_root, "*", new EnumerationOptions { RecurseSubdirectories = true, AttributesToSkip = FileAttributes.ReparsePoint }))
        {
            Directory.SetCreationTimeUtc(folder, DateTime.UtcNow.AddDays(-3));
            Directory.SetLastWriteTimeUtc(folder, DateTime.UtcNow.AddDays(-3));
        }
    }

    private static void CreateJunction(string link, string target)
    {
        using var process = Process.Start(new ProcessStartInfo("cmd.exe", $"/c mklink /J \"{link}\" \"{target}\"")
        {
            CreateNoWindow = true, RedirectStandardOutput = true
        })!;
        process.StandardOutput.ReadToEnd();
        process.WaitForExit();
        Assert.True(new DirectoryInfo(link).Attributes.HasFlag(FileAttributes.ReparsePoint));
    }

    private CleanupResult Run(bool delete, CleanupRoot? root = null, CancellationToken token = default) =>
        new CleanupRun(CleanupCategory.UserTemp, delete, DateTime.UtcNow, null, token).Execute([root ?? new CleanupRoot(_root, Day)]);

    [Fact]
    public void Scan_CountsOldFiles_AndChangesNothing()
    {
        string file = CreateFile($@"{_root}\a.tmp", 100);
        string nested = CreateFile($@"{_root}\app\sub\b.tmp", 50);
        CreateFile($@"{_root}\new.tmp", ageHours: 1);
        AgeFolders();

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 2, Bytes: 150, Recent: 1), Run(false));
        Assert.True(File.Exists(file) && File.Exists(nested));
    }

    [Fact]
    public void Clean_DeletesOldFilesAndTheirFolders_ButNotTheRoot()
    {
        CreateFile($@"{_root}\a.tmp", 100);
        CreateFile($@"{_root}\app\sub\b.tmp", 50);
        CreateFile($@"{_root}\app\{new string('x', 200)}\{new string('y', 200)}.tmp", 7);
        AgeFolders();

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 3, Bytes: 157), Run(true));
        Assert.True(Directory.Exists(_root));
        Assert.Empty(Directory.EnumerateFileSystemEntries(_root));
    }

    [Fact]
    public void Clean_KeepsRecentFiles_AndEverythingInTheSameFolder()
    {
        CreateFile($@"{_root}\app\old.tmp");
        CreateFile($@"{_root}\app\sub\new.tmp", ageHours: 1);
        // Copied today from an old archive: only the creation time tells.
        string copied = CreateFile($@"{_root}\copied.tmp");
        File.SetCreationTimeUtc(copied, DateTime.UtcNow);
        AgeFolders();

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Recent: 3), Run(true));
        Assert.True(File.Exists($@"{_root}\app\old.tmp") && File.Exists(copied));
    }

    [Fact]
    public void Clean_LeavesEmptyFoldersAndTheLowIntegrityFolder()
    {
        Directory.CreateDirectory($@"{_root}\empty");
        CreateFile($@"{_root}\Low\a.tmp");
        AgeFolders();

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp), Run(true));
        Assert.True(Directory.Exists($@"{_root}\empty") && File.Exists($@"{_root}\Low\a.tmp"));
    }

    [Fact]
    public void Clean_KeepsOpenFiles_AndEverythingInTheSameFolder()
    {
        string open = CreateFile($@"{_root}\app\z-open.tmp");
        CreateFile($@"{_root}\app\a.tmp");
        string single = CreateFile($@"{_root}\single.tmp");
        CreateFile($@"{_root}\free.tmp", 5);
        AgeFolders();

        // Sharing everything, which would let a plain delete succeed.
        using var first = new FileStream(open, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        using var second = new FileStream(single, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 1, Bytes: 5, InUse: 3), Run(true));
        Assert.True(File.Exists(open) && File.Exists($@"{_root}\app\a.tmp") && File.Exists(single));
    }

    [Fact]
    public void Clean_KeepsTheFolderOfALoadedLibrary()
    {
        string library = $@"{_root}\app\copy.dll";
        Directory.CreateDirectory($@"{_root}\app");
        File.Copy(Path.Combine(Environment.SystemDirectory, "version.dll"), library);
        Age(library);
        CreateFile($@"{_root}\app\a.dat");
        AgeFolders();

        nint module = NativeLibrary.Load(library);
        try
        {
            Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, InUse: 2), Run(true));
            Assert.True(File.Exists(library) && File.Exists($@"{_root}\app\a.dat"));
        }
        finally
        {
            NativeLibrary.Free(module);
        }
    }

    [Fact]
    public void Clean_NeverFollowsJunctions()
    {
        string safe = CreateFile($@"{_outside}\keep.txt");
        CreateFile($@"{_root}\app\a.tmp");
        CreateJunction($@"{_root}\link", _outside);
        CreateJunction($@"{_root}\app\link", _outside);
        AgeFolders();

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 1, Bytes: 10, Links: 2), Run(true));
        Assert.True(File.Exists(safe));
        Assert.True(Directory.Exists($@"{_root}\link") && Directory.Exists($@"{_root}\app\link"));
    }

    [Fact]
    public void Clean_TouchesNothing_WhenTheRootIsOrLeadsThroughALink()
    {
        string safe = CreateFile($@"{_outside}\sub\keep.txt");
        CreateJunction($@"{_base}\link", _outside);

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Links: 1), Run(true, new CleanupRoot($@"{_base}\link", Day)));
        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Links: 1), Run(true, new CleanupRoot($@"{_base}\link\sub", Day)));
        // Not resolved, so it cannot lead out of a root either.
        Assert.Equal(0, Run(true, new CleanupRoot($@"{_root}\..\outside", Day)).Files);
        Assert.True(File.Exists(safe));
    }

    [Fact]
    public void Clean_RefusesAFile_WhenItsFolderIsReplacedByALinkAfterTheListing()
    {
        string safe = CreateFile($@"{_outside}\a.tmp");
        string folder = $@"{_root}\app";
        for (int i = 0; i < 3; i++)
        {
            CreateFile($@"{folder}\{(char)('a' + i)}.tmp");
        }
        AgeFolders();

        // The first token check comes after listing the root, the later ones while its files are handled.
        var swapped = false;
        var run = new CleanupRun(CleanupCategory.UserTemp, true, DateTime.UtcNow, _ =>
        {
            if (!swapped)
            {
                swapped = true;
                Directory.Move(folder, $@"{_base}\moved");
                CreateJunction(folder, _outside);
            }
        }, default);
        Thread.Sleep(250);
        var result = run.Execute([new CleanupRoot(_root, Day)]);

        Assert.True(swapped);
        Assert.Equal(0, result.Files);
        Assert.True(File.Exists(safe));
        Assert.Equal(3, Directory.GetFiles($@"{_base}\moved").Length);
    }

    [Fact]
    public void DeletingThroughALinkedFolder_IsRefused()
    {
        string safe = CreateFile($@"{_outside}\a.tmp");
        CreateJunction($@"{_root}\app", _outside);

        Assert.Equal(CleanupFileOutcome.Link, CleanupFile.Delete($@"{_root}\app\a.tmp", DateTime.UtcNow, commit: true, out _));
        CleanupFile.DeleteEmptyFolder($@"{_root}\app");
        Assert.True(File.Exists(safe) && Directory.Exists($@"{_root}\app"));
    }

    [Fact]
    public void Clean_HardLink_KeepsTheOtherName_AndCountsNoSpace()
    {
        string safe = CreateFile($@"{_outside}\keep.bin", 500);
        Assert.True(CreateHardLinkW($@"{_root}\a.tmp", safe, 0));

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 1), Run(true));
        Assert.Equal(500, new FileInfo(safe).Length);
    }

    [Fact]
    public void Clean_KeepsReadOnlyFiles()
    {
        string file = CreateFile($@"{_root}\a.tmp");
        File.SetAttributes(file, FileAttributes.ReadOnly);

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Denied: 1), Run(true));
        Assert.True(File.GetAttributes(file).HasFlag(FileAttributes.ReadOnly));
    }

    [Fact]
    public void Clean_WithPattern_TakesOnlyMatchingFilesDirectlyInTheFolder()
    {
        CreateFile($@"{_root}\thumbcache_96.db", 20, ageHours: 0);
        CreateFile($@"{_root}\iconcache_96.db");
        CreateFile($@"{_root}\sub\thumbcache_96.db");

        var root = new CleanupRoot(_root, TimeSpan.Zero, "thumbcache_*.db", Subfolders: false, KeepTogether: false);
        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 1, Bytes: 20), Run(true, root));
        Assert.True(File.Exists($@"{_root}\iconcache_96.db") && File.Exists($@"{_root}\sub\thumbcache_96.db"));
    }

    [Fact]
    public void Clean_WithoutKeepingTogether_JudgesEachFile_AndLeavesTheFolders()
    {
        CreateFile($@"{_root}\WATCHDOG\old.dmp", 20);
        CreateFile($@"{_root}\WATCHDOG\new.dmp", ageHours: 1);
        CreateFile($@"{_root}\WATCHDOG\note.txt");
        CreateFile($@"{_root}\OTHER\old.dmp", 5);

        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp, Files: 2, Bytes: 25, Recent: 1),
            Run(true, new CleanupRoot(_root, Day, "*.dmp", KeepTogether: false)));
        Assert.True(File.Exists($@"{_root}\WATCHDOG\note.txt") && Directory.Exists($@"{_root}\OTHER"));
    }

    [Fact]
    public void Clean_CanBeCancelled_AndAMissingFolderIsNoError()
    {
        string file = CreateFile($@"{_root}\a.tmp");
        Assert.Equal(CleanupStatus.Cancelled, Run(true, token: new CancellationToken(true)).Status);
        Assert.True(File.Exists(file));
        Assert.Equal(new CleanupResult(CleanupCategory.UserTemp), Run(true, new CleanupRoot($@"{_base}\none", Day)));
    }

    [Fact]
    public void Catalog_UsesOnlyKnownFolders_AndIgnoresTempVariable()
    {
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        string reports = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) + @"\Microsoft\Windows\WER\";
        string? temp = Environment.GetEnvironmentVariable("TEMP");
        try
        {
            Environment.SetEnvironmentVariable("TEMP", _outside);
            Assert.Equal(local + @"\Temp", Assert.Single(CleanupCatalog.GetRoots(CleanupCategory.UserTemp)).Path);
        }
        finally
        {
            Environment.SetEnvironmentVariable("TEMP", temp);
        }

        foreach (var category in CleanupCatalog.All)
        {
            foreach (var root in CleanupCatalog.GetRoots(category))
            {
                bool perUser = root.Path.StartsWith(local + @"\", StringComparison.OrdinalIgnoreCase);
                Assert.Equal(!CleanupCatalog.NeedsAdmin(category), perUser);
                Assert.True(perUser || root.Path.StartsWith(reports, StringComparison.OrdinalIgnoreCase) ||
                            root.Path.StartsWith(windows + @"\", StringComparison.OrdinalIgnoreCase) ||
                            root is { Pattern: "MEMORY.DMP", Subfolders: false } && root.Path == windows);
                Assert.True(root.MinimumAge >= Day || root.Pattern == "thumbcache_*.db");
            }
        }
        Assert.False(CleanupCatalog.SelectedByDefault(CleanupCategory.RecycleBin));
        Assert.False(CleanupCatalog.SelectedByDefault(CleanupCategory.UpdateDownloads));
    }

    [Fact]
    public void Request_RoundTrips()
    {
        var request = new CleanupRequest(true, Guid.NewGuid(), [CleanupCategory.WindowsTemp, CleanupCategory.UpdateDownloads]);
        var parsed = CleanupRequest.FromArguments(request.ToArguments());
        Assert.NotNull(parsed);
        Assert.True(parsed.Delete);
        Assert.Equal(request.PipeName, parsed.PipeName);
        Assert.Equal(request.Categories, parsed.Categories);
    }

    [Theory]
    [InlineData("clean", @"C:\Windows")]
    [InlineData("clean", "")]
    [InlineData("clean", "2")]
    [InlineData("clean", "windowstemp")]
    [InlineData("clean", "WindowsTemp,WindowsTemp")]
    [InlineData("clean", "WindowsTemp, UpdateDownloads")]
    // The helper may run as another user, so it must not touch per-user places.
    [InlineData("clean", "UserTemp")]
    [InlineData("clean", "WindowsTemp,RecycleBin")]
    [InlineData("delete", "WindowsTemp")]
    public void Request_RejectsAnythingButSystemCategoryNames(string action, string categories) =>
        Assert.Null(CleanupRequest.FromArguments([CleanupRequest.Argument, action, Guid.NewGuid().ToString("N"), categories]));

    [Fact]
    public void Request_RejectsOtherPipeNamesAndExtraArguments()
    {
        Assert.Null(CleanupRequest.FromArguments([CleanupRequest.Argument, "scan", @"..\other", "WindowsTemp"]));
        Assert.Null(CleanupRequest.FromArguments([CleanupRequest.Argument, "scan", Guid.NewGuid().ToString("N"), "WindowsTemp", "x"]));
    }

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateHardLinkW(string link, string file, nint security);
}
