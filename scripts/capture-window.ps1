<#
.SYNOPSIS
    Saves a picture of a window, also when other windows cover it. Used to check the user interface.
#>
param(
    [Parameter(Mandatory)] [int] $ProcessId,
    [Parameter(Mandatory)] [string] $Path,
    # Part of the window title, for programs with several windows.
    [string] $Title = ''
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing @'
using System; using System.Collections.Generic; using System.Drawing; using System.Runtime.InteropServices; using System.Text;
public static class WindowCapture {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int n);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
    public static string Save(int pid, string title, string path) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        IntPtr best = IntPtr.Zero; long area = 0;
        EnumWindows((h, p) => {
            int owner; GetWindowThreadProcessId(h, out owner);
            if (owner != pid || !IsWindowVisible(h)) return true;
            var text = new StringBuilder(256); GetWindowText(h, text, 256);
            if (title.Length > 0 && text.ToString().IndexOf(title, StringComparison.OrdinalIgnoreCase) < 0) return true;
            RECT r; GetWindowRect(h, out r); long a = (long)(r.R - r.L) * (r.B - r.T);
            if (a > area) { area = a; best = h; }
            return true;
        }, IntPtr.Zero);
        if (best == IntPtr.Zero) throw new Exception("No visible window.");
        RECT o, v; GetWindowRect(best, out o); DwmGetWindowAttribute(best, 9, out v, 16);
        using (var all = new Bitmap(o.R - o.L, o.B - o.T)) {
            using (var g = Graphics.FromImage(all)) { IntPtr dc = g.GetHdc(); PrintWindow(best, dc, 2); g.ReleaseHdc(dc); }
            using (var part = all.Clone(new Rectangle(v.L - o.L, v.T - o.T, v.R - v.L, v.B - v.T), all.PixelFormat)) part.Save(path);
        }
        return (v.R - v.L) + " x " + (v.B - v.T);
    }
}
'@
[WindowCapture]::Save($ProcessId, $Title, [IO.Path]::GetFullPath($Path))
