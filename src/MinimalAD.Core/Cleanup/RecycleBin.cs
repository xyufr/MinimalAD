using System.Runtime.InteropServices;

namespace MinimalAD.Core.Cleanup;

/// <summary>The current user's recycle bin on all drives, read and emptied by Windows itself.</summary>
internal static class RecycleBin
{
    private const uint NoConfirmation = 1;
    private const uint NoProgress = 2;
    private const uint NoSound = 4;

    public static CleanupResult Run(bool delete)
    {
        var before = Query();
        if (!delete || before.Items == 0)
        {
            return new CleanupResult(CleanupCategory.RecycleBin, Files: before.Items, Bytes: before.Bytes);
        }
        int error = SHEmptyRecycleBinW(0, null, NoConfirmation | NoProgress | NoSound);
        var after = Query();
        long files = Math.Max(0, before.Items - after.Items);
        return new CleanupResult(CleanupCategory.RecycleBin, error < 0 && files == 0 ? CleanupStatus.Failed : CleanupStatus.Done,
            files, Math.Max(0, before.Bytes - after.Bytes), Denied: after.Items);
    }

    private static BinInfo Query()
    {
        var info = new BinInfo { Size = Marshal.SizeOf<BinInfo>() };
        int error = SHQueryRecycleBinW(null, ref info);
        return error >= 0 ? info : throw new IOException("Windows could not read the recycle bin.", error);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BinInfo
    {
        public int Size;
        public long Bytes;
        public long Items;
    }

    [DllImport("shell32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int SHQueryRecycleBinW(string? root, ref BinInfo info);

    [DllImport("shell32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int SHEmptyRecycleBinW(nint window, string? root, uint flags);
}
