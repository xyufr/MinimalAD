using System.Runtime.InteropServices;
using System.Text;

namespace MinimalAD.Core.Startup;

/// <summary>Reads what a .lnk file points to without looking for or opening the target.</summary>
internal static class ShellShortcut
{
    /// <returns>An empty target for shortcuts to things that are not files, such as store apps.</returns>
    public static (string Target, string Arguments) Read(string path)
    {
        var link = (IShellLinkW)new ShellLink();
        try
        {
            ((IPersistFile)link).Load(path, 0);
            var target = new StringBuilder(1024);
            var arguments = new StringBuilder(4096);
            link.GetPath(target, target.Capacity, 0, 4 /* SLGP_RAWPATH */);
            link.GetArguments(arguments, arguments.Capacity);
            return (FindInstalledTarget(path) ?? target.ToString(), arguments.ToString());
        }
        finally
        {
            Marshal.FinalReleaseComObject(link);
        }
    }

    /// <summary>
    /// Shortcuts made by Windows Installer name a product instead of a file; their path is only the icon.
    /// Returns null for other shortcuts.
    /// </summary>
    private static string? FindInstalledTarget(string shortcut)
    {
        var product = new StringBuilder(39);
        var feature = new StringBuilder(39);
        var component = new StringBuilder(39);
        if (MsiGetShortcutTargetW(shortcut, product, feature, component) != 0)
        {
            return null;
        }
        var path = new StringBuilder(1024);
        int length = path.Capacity;
        // Not installed on this computer: better no file than the icon.
        return MsiGetComponentPathW(product.ToString(), component.ToString(), path, ref length) == 3 /* INSTALLSTATE_LOCAL */
            ? path.ToString()
            : "";
    }

    [DllImport("msi.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern uint MsiGetShortcutTargetW(string shortcut, StringBuilder product, StringBuilder feature, StringBuilder component);

    [DllImport("msi.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int MsiGetComponentPathW(string product, string component, StringBuilder path, ref int length);

    [ComImport, Guid("00021401-0000-0000-C000-000000000046")]
    private class ShellLink;

    // Only the first methods are declared; the order must match the Windows headers.
    [ComImport, Guid("000214F9-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellLinkW
    {
        void GetPath([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder file, int capacity, nint findData, uint flags);
        void GetIDList(out nint idList);
        void SetIDList(nint idList);
        void GetDescription([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder text, int capacity);
        void SetDescription([MarshalAs(UnmanagedType.LPWStr)] string text);
        void GetWorkingDirectory([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder folder, int capacity);
        void SetWorkingDirectory([MarshalAs(UnmanagedType.LPWStr)] string folder);
        void GetArguments([Out, MarshalAs(UnmanagedType.LPWStr)] StringBuilder arguments, int capacity);
    }

    [ComImport, Guid("0000010B-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IPersistFile
    {
        void GetClassID(out Guid classId);
        [PreserveSig] int IsDirty();
        void Load([MarshalAs(UnmanagedType.LPWStr)] string file, uint mode);
    }
}
