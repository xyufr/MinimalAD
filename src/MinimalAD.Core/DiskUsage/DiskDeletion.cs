using System.ComponentModel;
using System.Runtime.InteropServices;

namespace MinimalAD.Core.DiskUsage;

public enum DiskDeleteStatus
{
    Deleted,
    /// <summary>The user said no in a window of Windows itself.</summary>
    Cancelled,
    Protected,
    /// <summary>The recycle bin does not take paths of this length.</summary>
    PathTooLong,
    /// <summary>Of a folder, a part may be gone.</summary>
    Failed
}

/// <param name="Message">The reason from Windows, if there is one.</param>
public sealed record DiskDeleteResult(DiskDeleteStatus Status, string? Message = null);

/// <summary>Deletes files and folders that the user has selected and confirmed. Links are removed, never followed.</summary>
public static class DiskDeletion
{
    private const int MaxRecyclePath = 259;
    private const int OperationCancelled = 0x75;
    private const int ErrorCancelled = 1223;

    /// <summary>Nothing inside these can be deleted here.</summary>
    private static readonly string[] ProtectedTrees = Existing(
        Environment.GetFolderPath(Environment.SpecialFolder.Windows),
        Path.Join(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "WindowsApps"),
        SystemDrive("Boot"), SystemDrive("EFI"), SystemDrive("Recovery"), SystemDrive("bootmgr"), SystemDrive("BOOTNXT"));

    /// <summary>These cannot be deleted themselves, but files and folders inside them can.</summary>
    private static readonly string[] ProtectedFolders = Existing(
        Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
        Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86),
        Environment.GetFolderPath(Environment.SpecialFolder.CommonProgramFiles),
        Environment.GetFolderPath(Environment.SpecialFolder.CommonProgramFilesX86),
        Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),
        SystemDrive("Users"),
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
        Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        Path.Join(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "AppData", "LocalLow"));

    /// <summary>In the root of any drive.</summary>
    private static readonly string[] ProtectedNames =
        ["$Recycle.Bin", "System Volume Information", "pagefile.sys", "hiberfil.sys", "swapfile.sys"];

    /// <summary>Whether Windows or the user's profile needs the path, or something inside it.</summary>
    /// <param name="path">A full path as <see cref="DiskScanTree.PathOf(int)"/> returns it.</param>
    public static bool IsProtected(string path)
    {
        path = Path.TrimEndingDirectorySeparator(path);
        string root = Path.GetPathRoot(path) ?? "";
        return path.Length <= root.Length ||
               ProtectedNames.Any(n => IsInside(path, Path.Join(root, n))) ||
               ProtectedTrees.Any(t => IsInside(path, t) || IsInside(t, path)) ||
               ProtectedFolders.Any(f => IsInside(f, path));
    }

    /// <summary>
    /// Moves to the recycle bin. Windows shows its own windows on top of the owner: for progress, for administrator
    /// approval, and before it deletes something for good that is too large for the recycle bin.
    /// </summary>
    public static DiskDeleteResult Recycle(string path, nint owner)
    {
        if (IsProtected(path))
        {
            return new DiskDeleteResult(DiskDeleteStatus.Protected);
        }
        if (path.Length > MaxRecyclePath)
        {
            return new DiskDeleteResult(DiskDeleteStatus.PathTooLong);
        }
        var result = new DiskDeleteResult(DiskDeleteStatus.Failed);
        // The shell needs a thread of this kind.
        var thread = new Thread(() =>
        {
            var operation = new FileOperation
            {
                Owner = owner,
                Function = 3, // FO_DELETE
                From = path + "\0",
                // FOF_ALLOWUNDO, FOF_NOCONFIRMATION and FOF_WANTNUKEWARNING. Without the last one, files that are too
                // large for the recycle bin would be gone without a word.
                Flags = 0x40 | 0x10 | 0x4000
            };
            int error = SHFileOperationW(ref operation);
            result = !Exists(path) ? new DiskDeleteResult(DiskDeleteStatus.Deleted)
                : operation.Aborted || error is OperationCancelled or ErrorCancelled ? new DiskDeleteResult(DiskDeleteStatus.Cancelled)
                : new DiskDeleteResult(DiskDeleteStatus.Failed);
        });
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        thread.Join();
        return result;
    }

    /// <summary>Deletes for good. In a folder, files that cannot be deleted do not stop the others.</summary>
    public static DiskDeleteResult Delete(string path)
    {
        if (IsProtected(path))
        {
            return new DiskDeleteResult(DiskDeleteStatus.Protected);
        }
        string? message = null;
        try
        {
            var attributes = File.GetAttributes(DirectoryReader.ToLongPath(path));
            if (!attributes.HasFlag(FileAttributes.Directory))
            {
                DeleteItem(path, isFolder: false, attributes.HasFlag(FileAttributes.ReadOnly), ref message);
            }
            else
            {
                // The parent folder knows whether this is a link.
                var items = new List<DirectoryItem>();
                new DirectoryReader().Read(Path.GetDirectoryName(path)!, followLink: true, items, default);
                string name = Path.GetFileName(path);
                var item = items.Find(i => i.Name.Equals(name, StringComparison.OrdinalIgnoreCase));
                if (item.Name is null)
                {
                    return new DiskDeleteResult(DiskDeleteStatus.Failed);
                }
                DeleteFolder(path, item, ref message);
            }
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            // Already gone.
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            message = ex.Message;
        }
        return Exists(path) ? new DiskDeleteResult(DiskDeleteStatus.Failed, message) : new DiskDeleteResult(DiskDeleteStatus.Deleted);
    }

    private static void DeleteFolder(string path, DirectoryItem folder, ref string? message)
    {
        if (!folder.IsLink)
        {
            var items = new List<DirectoryItem>();
            int error = new DirectoryReader().Read(path, followLink: false, items, default);
            if (error != 0)
            {
                message ??= new Win32Exception(error).Message;
            }
            foreach (var item in items)
            {
                string child = Path.Join(path, item.Name);
                if (item.IsFolder)
                {
                    DeleteFolder(child, item, ref message);
                }
                else
                {
                    DeleteItem(child, isFolder: false, item.IsReadOnly, ref message);
                }
            }
        }
        DeleteItem(path, isFolder: true, folder.IsReadOnly, ref message);
    }

    private static void DeleteItem(string path, bool isFolder, bool isReadOnly, ref string? message)
    {
        string longPath = DirectoryReader.ToLongPath(path);
        try
        {
            if (isReadOnly)
            {
                File.SetAttributes(longPath, File.GetAttributes(longPath) & ~FileAttributes.ReadOnly);
            }
            if (isFolder)
            {
                Directory.Delete(longPath);
            }
            else
            {
                File.Delete(longPath);
            }
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            // Already gone.
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            // The first problem is the cause; the folders above it then fail as well.
            message ??= ex.Message.Replace(@"\\?\", "");
        }
    }

    private static bool IsInside(string path, string folder) =>
        path.StartsWith(folder, StringComparison.OrdinalIgnoreCase) && (path.Length == folder.Length || path[folder.Length] == '\\');

    /// <summary>Also true for links whose target is missing.</summary>
    private static bool Exists(string path)
    {
        try
        {
            File.GetAttributes(DirectoryReader.ToLongPath(path));
            return true;
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            return false;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return true;
        }
    }

    private static string SystemDrive(string name) => Path.Join(Path.GetPathRoot(Environment.SystemDirectory), name);

    /// <summary>Without folders that this PC does not have.</summary>
    private static string[] Existing(params string[] paths) => paths.Where(Path.IsPathFullyQualified).ToArray();

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct FileOperation
    {
        public nint Owner;
        public uint Function;
        public string From;
        public string? To;
        public ushort Flags;
        [MarshalAs(UnmanagedType.Bool)]
        public bool Aborted;
        public nint Mappings;
        public string? Title;
    }

    [DllImport("shell32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int SHFileOperationW(ref FileOperation operation);
}
