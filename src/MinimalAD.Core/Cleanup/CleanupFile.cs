using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace MinimalAD.Core.Cleanup;

internal enum CleanupFileOutcome
{
    Done,
    Missing,
    Recent,
    InUse,
    Denied,
    /// <summary>A link, or a path that leads through one.</summary>
    Link
}

/// <summary>
/// Deletes single files through an open handle. All checks and the deletion apply to the file that was opened, so
/// replacing a folder with a link in between cannot redirect the deletion to another place.
/// </summary>
internal static class CleanupFile
{
    public const string LongPathPrefix = @"\\?\";

    private const uint DeleteAccess = 0x10000;
    private const uint ReadAttributes = 0x80;
    private const uint ShareAll = 7;
    private const uint OpenExisting = 3;
    private const uint OpenLinkItself = 0x00200000;
    private const uint AllowFolder = 0x02000000;
    private const int DispositionInfo = 4;

    /// <summary>Whether a folder exists and is reached without any link.</summary>
    public static CleanupFileOutcome CheckFolder(string path)
    {
        using var handle = Open(path, ReadAttributes, ShareAll, AllowFolder);
        return handle.IsInvalid ? FromError(Marshal.GetLastPInvokeError()) : CheckPlace(handle, path, out _);
    }

    /// <summary>Deletes a file that no program has open.</summary>
    /// <param name="commit">False only finds out whether the file could be deleted, and keeps it.</param>
    /// <param name="bytes">The space that is freed.</param>
    public static CleanupFileOutcome Delete(string path, DateTime cutoffUtc, bool commit, out long bytes)
    {
        bytes = 0;
        // Sharing nothing makes this fail when anyone has the file open.
        using var handle = Open(path, DeleteAccess | ReadAttributes, 0, 0);
        if (handle.IsInvalid)
        {
            return FromError(Marshal.GetLastPInvokeError());
        }
        var place = CheckPlace(handle, path, out var info);
        if (place != CleanupFileOutcome.Done)
        {
            return place;
        }
        if (Math.Max(info.Created, info.Written) > cutoffUtc.ToFileTimeUtc())
        {
            return CleanupFileOutcome.Recent;
        }

        if (!SetDelete(handle, true))
        {
            // Windows also refuses this for programs and libraries that are running.
            return (info.Attributes & (uint)FileAttributes.ReadOnly) != 0 ? CleanupFileOutcome.Denied : CleanupFileOutcome.InUse;
        }
        if (!commit)
        {
            SetDelete(handle, false);
            return CleanupFileOutcome.Done;
        }
        // With another hard link the content stays on the disk.
        bytes = info.Links > 1 ? 0 : (long)info.SizeHigh << 32 | info.SizeLow;
        return CleanupFileOutcome.Done;
    }

    public static void DeleteEmptyFolder(string path)
    {
        using var handle = Open(path, DeleteAccess | ReadAttributes, ShareAll, AllowFolder);
        if (!handle.IsInvalid && CheckPlace(handle, path, out var info) == CleanupFileOutcome.Done &&
            (info.Attributes & (uint)FileAttributes.Directory) != 0)
        {
            // Windows refuses this while the folder has content.
            SetDelete(handle, true);
        }
    }

    private static CleanupFileOutcome CheckPlace(SafeFileHandle handle, string path, out FileInformation info)
    {
        if (!GetFileInformationByHandle(handle, out info))
        {
            return CleanupFileOutcome.Denied;
        }
        if ((info.Attributes & (uint)FileAttributes.ReparsePoint) != 0)
        {
            return CleanupFileOutcome.Link;
        }
        var buffer = new char[path.Length + 260];
        uint length = GetFinalPathNameByHandleW(handle, buffer, (uint)buffer.Length, 0);
        if (length == 0)
        {
            return CleanupFileOutcome.Denied;
        }
        return length < buffer.Length &&
               new string(buffer, 0, (int)length).Equals(LongPathPrefix + path, StringComparison.OrdinalIgnoreCase)
            ? CleanupFileOutcome.Done
            : CleanupFileOutcome.Link;
    }

    private static CleanupFileOutcome FromError(int error) => error switch
    {
        2 or 3 => CleanupFileOutcome.Missing,
        32 or 33 => CleanupFileOutcome.InUse,
        _ => CleanupFileOutcome.Denied
    };

    private static SafeFileHandle Open(string path, uint access, uint share, uint flags) =>
        CreateFileW(LongPathPrefix + path, access, share, 0, OpenExisting, OpenLinkItself | flags, 0);

    private static bool SetDelete(SafeFileHandle handle, bool delete)
    {
        byte value = delete ? (byte)1 : (byte)0;
        return SetFileInformationByHandle(handle, DispositionInfo, ref value, 1);
    }

    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    private struct FileInformation
    {
        public uint Attributes;
        public long Created;
        public long Accessed;
        public long Written;
        public uint Volume;
        public uint SizeHigh;
        public uint SizeLow;
        public uint Links;
        public uint IndexHigh;
        public uint IndexLow;
    }

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string path, uint access, uint share, nint security, uint disposition, uint flags, nint template);

    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandle(SafeFileHandle file, out FileInformation info);

    [DllImport("kernel32.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, [Out] char[] path, uint length, uint flags);

    [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetFileInformationByHandle(SafeFileHandle file, int infoClass, ref byte delete, uint size);
}
