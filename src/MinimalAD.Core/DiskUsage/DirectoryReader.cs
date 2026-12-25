using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace MinimalAD.Core.DiskUsage;

/// <param name="IsLink">A symbolic link, junction or mounted folder. What it points to is stored elsewhere.</param>
/// <param name="FileId">Shared by all hard links to the same file. 0 when unknown.</param>
/// <param name="Modified">A UTC file time.</param>
internal readonly record struct DirectoryItem(string Name, bool IsFolder, bool IsLink, bool IsReadOnly, long Size, long Allocated, long FileId, long Modified);

/// <summary>
/// Reads folders with the sizes and file numbers that Windows returns along with the names, so that files need not be
/// opened one by one. Not thread-safe: each thread needs its own reader.
/// </summary>
internal sealed unsafe class DirectoryReader
{
    public const int FileNotFound = 2;
    public const int PathNotFound = 3;
    public const int AccessDenied = 5;

    private const int NoMoreFiles = 18;
    private const int IdBothInfo = 10;
    private const int FullInfo = 14;
    private const uint ListFolder = 1;
    private const uint ShareAll = 7;
    private const uint OpenExisting = 3;
    private const uint OpenLinkItself = 0x00200000;
    private const uint AllowFolder = 0x02000000;
    /// <summary>Set in the tag of links that stand for another file or folder, unlike cloud or compressed files.</summary>
    private const uint NameSurrogate = 0x20000000;
    /// <summary>Smaller files can be stored inside the file table, where they take no space of their own.</summary>
    private const int MaxResidentSize = 4096;

    // Pinned, because Windows writes to it.
    private readonly byte[] _buffer = GC.AllocateUninitializedArray<byte>(64 * 1024, pinned: true);

    /// <summary>The form of a full path that has no length limit.</summary>
    public static string ToLongPath(string path) =>
        path.StartsWith(@"\\?\", StringComparison.Ordinal) ? path
        : path.StartsWith(@"\\", StringComparison.Ordinal) ? @"\\?\UNC\" + path[2..]
        : @"\\?\" + path;

    /// <summary>Adds the content of a folder to a list.</summary>
    /// <param name="followLink">Whether to read the target when the folder is a link.</param>
    /// <returns>0, or the Windows error that ended the reading.</returns>
    public int Read(string folder, bool followLink, List<DirectoryItem> items, CancellationToken token)
    {
        using var handle = CreateFileW(ToLongPath(folder), ListFolder, ShareAll, 0, OpenExisting,
            AllowFolder | (followLink ? 0 : OpenLinkItself), 0);
        if (handle.IsInvalid)
        {
            return Marshal.GetLastPInvokeError();
        }

        int infoClass = IdBothInfo;
        bool first = true;
        fixed (byte* buffer = _buffer)
        {
            while (!token.IsCancellationRequested)
            {
                if (!GetFileInformationByHandleEx(handle, infoClass, buffer, (uint)_buffer.Length))
                {
                    int error = Marshal.GetLastPInvokeError();
                    // Some file systems have no file numbers.
                    if (first && infoClass == IdBothInfo && error is 1 or 50 or 87 or 124)
                    {
                        infoClass = FullInfo;
                        continue;
                    }
                    return error == NoMoreFiles || first && error == FileNotFound ? 0 : error;
                }
                first = false;
                ReadEntries(folder, buffer, infoClass, items);
            }
        }
        return 0;
    }

    private static void ReadEntries(string folder, byte* entry, int infoClass, List<DirectoryItem> items)
    {
        while (true)
        {
            // FILE_ID_BOTH_DIR_INFO and FILE_FULL_DIR_INFO begin with the same fields.
            var name = new ReadOnlySpan<char>(entry + (infoClass == IdBothInfo ? 104 : 68), *(int*)(entry + 60) / 2);
            if (name is not ("." or ".."))
            {
                var attributes = (FileAttributes)(*(uint*)(entry + 56));
                bool folderItem = attributes.HasFlag(FileAttributes.Directory);
                bool link = attributes.HasFlag(FileAttributes.ReparsePoint) && (*(uint*)(entry + 64) & NameSurrogate) != 0;
                string text = name.ToString();
                long size = 0;
                long allocated = 0;
                if (!folderItem && !link)
                {
                    size = *(long*)(entry + 40);
                    allocated = *(long*)(entry + 48);
                    // The folder does not know the real size of compressed, sparse and cloud files.
                    if ((attributes & (FileAttributes.Compressed | FileAttributes.SparseFile)) != 0 || allocated == 0 && size > MaxResidentSize)
                    {
                        allocated = GetAllocated(Path.Join(folder, text)) ?? allocated;
                    }
                }
                items.Add(new DirectoryItem(text, folderItem, link, attributes.HasFlag(FileAttributes.ReadOnly), size, allocated,
                    infoClass == IdBothInfo ? *(long*)(entry + 96) : 0, *(long*)(entry + 24)));
            }
            uint next = *(uint*)entry;
            if (next == 0)
            {
                return;
            }
            entry += next;
        }
    }

    private static long? GetAllocated(string path)
    {
        uint low = GetCompressedFileSizeW(ToLongPath(path), out uint high);
        return low == uint.MaxValue && Marshal.GetLastPInvokeError() != 0 ? null : (long)high << 32 | low;
    }

    /// <summary>The path without short names, links or substituted drives, or the same path when there is no better one.</summary>
    public static string Resolve(string path)
    {
        using var handle = CreateFileW(ToLongPath(path), 0, ShareAll, 0, OpenExisting, AllowFolder, 0);
        if (handle.IsInvalid)
        {
            return path;
        }
        var buffer = new char[32768];
        uint length = GetFinalPathNameByHandleW(handle, buffer, (uint)buffer.Length, 0);
        string result = new(buffer, 0, length < buffer.Length ? (int)length : 0);
        // Network paths stay as the user knows them.
        return result.Length >= 7 && result.StartsWith(@"\\?\", StringComparison.Ordinal) && result[5] == ':' ? result[4..] : path;
    }

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string path, uint access, uint share, nint security, uint disposition, uint flags, nint template);

    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int infoClass, byte* buffer, uint size);

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetCompressedFileSizeW(string path, out uint high);

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, [Out] char[] path, uint length, uint flags);
}
