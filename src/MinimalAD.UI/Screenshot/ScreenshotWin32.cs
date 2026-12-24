using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Screenshot;

internal static class ScreenshotWin32
{
    internal const int WM_HOTKEY = 0x0312;
    internal const int WM_DPICHANGED = 0x02E0;
    internal const uint MOD_NOREPEAT = 0x4000;

    internal const int WS_EX_TRANSPARENT = 0x00000020;
    internal const int WS_EX_NOACTIVATE = 0x08000000;

    private const int GWL_EXSTYLE = -20;
    private const uint GA_ROOT = 2;
    private const uint MOUSEEVENTF_WHEEL = 0x0800;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x11;
    private const uint SWP_NOACTIVATE = 0x0010;
    private const int SM_XVIRTUALSCREEN = 76;
    private const int SM_YVIRTUALSCREEN = 77;
    private const int SM_CXVIRTUALSCREEN = 78;
    private const int SM_CYVIRTUALSCREEN = 79;
    private const uint MONITOR_DEFAULTTONEAREST = 2;
    private const int DWMWA_EXTENDED_FRAME_BOUNDS = 9;
    private const int DWMWA_CLOAKED = 14;
    private const uint SRCCOPY = 0x00CC0020;
    private const uint DIB_RGB_COLORS = 0;
    private static readonly IntPtr HWND_TOPMOST = new(-1);
    private static readonly IntPtr PerMonitorAwareV2 = new(-4);

    internal readonly record struct MonitorArea(PixelRect Bounds, double Scale);

    /// <summary>
    /// The app is system-DPI aware, so Windows virtualizes coordinates on monitors with another scale and a screen
    /// copy would be cropped. Everything the screenshot feature does with screen coordinates, including creating its
    /// windows, runs inside this scope to get real pixels on every monitor.
    /// </summary>
    internal static IDisposable UsePhysicalPixels() => new DpiScope(SetThreadDpiAwarenessContext(PerMonitorAwareV2));

    internal static PixelRect GetVirtualScreen() => new(
        GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN),
        GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));

    internal static IReadOnlyList<MonitorArea> GetMonitors()
    {
        var monitors = new List<MonitorArea>();
        EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, (IntPtr handle, IntPtr _, ref RECT r, IntPtr _) =>
        {
            double scale = GetDpiForMonitor(handle, 0, out uint dpi, out _) == 0 && dpi > 0 ? dpi / 96.0 : 1.0;
            monitors.Add(new MonitorArea(new PixelRect(r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top), scale));
            return true;
        }, IntPtr.Zero);
        return monitors;
    }

    /// <summary>True when the user works in a window of this app other than the given ones.</summary>
    internal static bool IsOwnWindowActive(params IntPtr[] except)
    {
        IntPtr window = GetForegroundWindow();
        GetWindowThreadProcessId(window, out int processId);
        return processId == Environment.ProcessId && !except.Contains(window);
    }

    /// <summary>
    /// Visible frame of the active window in physical screen pixels, without its shadow.
    /// Null when there is none, for example while the desktop or the taskbar is active.
    /// </summary>
    internal static PixelRect? GetActiveWindowBounds()
    {
        using var _ = UsePhysicalPixels();
        IntPtr window = GetForegroundWindow();
        if (window == IntPtr.Zero || !IsWindowVisible(window) || IsIconic(window))
        {
            return null;
        }
        var className = new StringBuilder(256);
        GetClassName(window, className, className.Capacity);
        if (className.ToString() is "Progman" or "WorkerW" or "Shell_TrayWnd" or "Shell_SecondaryTrayWnd")
        {
            return null;
        }
        // Suspended store apps and windows on another virtual desktop count as visible but are not drawn.
        if (DwmGetWindowAttribute(window, DWMWA_CLOAKED, out int cloaked, sizeof(int)) == 0 && cloaked != 0)
        {
            return null;
        }
        if (DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, out RECT r, Marshal.SizeOf<RECT>()) != 0)
        {
            return null;
        }
        // The borders of a maximized window can reach into the neighbouring monitor.
        var info = new MONITORINFO { cbSize = (uint)Marshal.SizeOf<MONITORINFO>() };
        if (IsZoomed(window) && GetMonitorInfo(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), ref info))
        {
            r.Left = Math.Max(r.Left, info.rcMonitor.Left);
            r.Top = Math.Max(r.Top, info.rcMonitor.Top);
            r.Right = Math.Min(r.Right, info.rcMonitor.Right);
            r.Bottom = Math.Min(r.Bottom, info.rcMonitor.Bottom);
        }
        return new PixelRect(r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top);
    }

    internal static BitmapSource CaptureScreenBgr32(PixelRect bounds)
    {
        BitmapSource? image = null;
        CaptureScreen(bounds, (bits, size) =>
        {
            image = BitmapSource.Create(bounds.Width, bounds.Height, 96, 96, PixelFormats.Bgr32, null, bits, size, bounds.Width * 4);
            image.Freeze();
        });
        return image!;
    }

    /// <summary>Copies physical screen pixels as 32-bit BGR rows from top to bottom.</summary>
    internal static byte[] CapturePixels(PixelRect bounds, byte[]? buffer = null)
    {
        buffer ??= new byte[bounds.Width * bounds.Height * 4];
        using var _ = UsePhysicalPixels();
        CaptureScreen(bounds, (bits, size) => Marshal.Copy(bits, buffer, 0, size));
        return buffer;
    }

    private static void CaptureScreen(PixelRect bounds, Action<IntPtr, int> read)
    {
        IntPtr screenDc = GetDC(IntPtr.Zero);
        if (screenDc == IntPtr.Zero)
        {
            throw new Win32Exception(Marshal.GetLastWin32Error());
        }

        IntPtr memDc = IntPtr.Zero;
        IntPtr hBitmap = IntPtr.Zero;
        IntPtr oldBitmap = IntPtr.Zero;
        try
        {
            memDc = CreateCompatibleDC(screenDc);
            if (memDc == IntPtr.Zero)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }

            var bmi = new BITMAPINFOHEADER
            {
                biSize = (uint)Marshal.SizeOf<BITMAPINFOHEADER>(),
                biWidth = bounds.Width,
                biHeight = -bounds.Height, // top-down DIB
                biPlanes = 1,
                biBitCount = 32,
                biCompression = 0 // BI_RGB
            };

            hBitmap = CreateDIBSection(screenDc, ref bmi, DIB_RGB_COLORS, out IntPtr bits, IntPtr.Zero, 0);
            if (hBitmap == IntPtr.Zero || bits == IntPtr.Zero)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }

            oldBitmap = SelectObject(memDc, hBitmap);
            if (!BitBlt(memDc, 0, 0, bounds.Width, bounds.Height, screenDc, bounds.X, bounds.Y, SRCCOPY))
            {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }

            read(bits, bounds.Width * 4 * bounds.Height);
        }
        finally
        {
            if (memDc != IntPtr.Zero)
            {
                if (oldBitmap != IntPtr.Zero) SelectObject(memDc, oldBitmap);
                DeleteDC(memDc);
            }
            if (hBitmap != IntPtr.Zero) DeleteObject(hBitmap);
            ReleaseDC(IntPtr.Zero, screenDc);
        }
    }

    internal static void PlaceTopmost(IntPtr hwnd, PixelRect r)
    {
        using var _ = UsePhysicalPixels();
        SetWindowPos(hwnd, HWND_TOPMOST, r.X, r.Y, r.Width, r.Height, SWP_NOACTIVATE);
    }

    internal static void AddExtendedStyle(IntPtr hwnd, int style) =>
        SetWindowLongPtr(hwnd, GWL_EXSTYLE, GetWindowLongPtr(hwnd, GWL_EXSTYLE) | style);

    /// <summary>The window stays visible on the monitor but is missing in screen copies.</summary>
    internal static void ExcludeFromCapture(IntPtr hwnd) => SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

    internal static void GetCursor(out int x, out int y)
    {
        using var _ = UsePhysicalPixels();
        GetCursorPos(out var point);
        (x, y) = (point.X, point.Y);
    }

    internal static void MoveCursor(int x, int y)
    {
        using var _ = UsePhysicalPixels();
        SetCursorPos(x, y);
    }

    /// <summary>Some programs only scroll while they are active.</summary>
    internal static void ActivateWindowAt(int x, int y)
    {
        using var _ = UsePhysicalPixels();
        IntPtr window = WindowFromPoint(new POINT { X = x, Y = y });
        if (window != IntPtr.Zero)
        {
            SetForegroundWindow(GetAncestor(window, GA_ROOT));
        }
    }

    /// <summary>Turns the mouse wheel at the pointer position; negative scrolls down.</summary>
    internal static void Wheel(int delta) => mouse_event(MOUSEEVENTF_WHEEL, 0, 0, delta, IntPtr.Zero);

    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out int lpdwProcessId);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsIconic(IntPtr hWnd);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsZoomed(IntPtr hWnd);

    [DllImport("user32.dll", EntryPoint = "GetClassNameW", CharSet = CharSet.Unicode)]
    private static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll")]
    private static extern IntPtr MonitorFromWindow(IntPtr hWnd, uint dwFlags);

    [DllImport("user32.dll", EntryPoint = "GetMonitorInfoW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetMonitorInfo(IntPtr hMonitor, ref MONITORINFO lpmi);

    [DllImport("dwmapi.dll")]
    private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out RECT pvAttribute, int cbAttribute);

    [DllImport("dwmapi.dll")]
    private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    private static extern nint GetWindowLongPtr(IntPtr hWnd, int nIndex);

    [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    private static extern nint SetWindowLongPtr(IntPtr hWnd, int nIndex, nint dwNewLong);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetCursorPos(out POINT lpPoint);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetCursorPos(int x, int y);

    [DllImport("user32.dll")]
    private static extern IntPtr WindowFromPoint(POINT point);

    [DllImport("user32.dll")]
    private static extern IntPtr GetAncestor(IntPtr hwnd, uint gaFlags);

    [DllImport("user32.dll")]
    private static extern void mouse_event(uint dwFlags, int dx, int dy, int dwData, IntPtr dwExtraInfo);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool RegisterHotKey(IntPtr hWnd, int id, uint fsModifiers, uint vk);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool UnregisterHotKey(IntPtr hWnd, int id);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpiContext);

    [DllImport("user32.dll")]
    private static extern int GetSystemMetrics(int nIndex);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumDisplayMonitors(IntPtr hdc, IntPtr lprcClip, MonitorEnumProc lpfnEnum, IntPtr dwData);

    [DllImport("shcore.dll")]
    private static extern int GetDpiForMonitor(IntPtr hmonitor, int dpiType, out uint dpiX, out uint dpiY);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr GetDC(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteDC(IntPtr hdc);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateDIBSection(IntPtr hdc, ref BITMAPINFOHEADER pbmi, uint iUsage, out IntPtr ppvBits, IntPtr hSection, uint dwOffset);

    [DllImport("gdi32.dll")]
    private static extern IntPtr SelectObject(IntPtr hdc, IntPtr hgdiobj);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteObject(IntPtr hObject);

    [DllImport("gdi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool BitBlt(IntPtr hdcDest, int xDest, int yDest, int width, int height, IntPtr hdcSrc, int xSrc, int ySrc, uint rop);

    [return: MarshalAs(UnmanagedType.Bool)]
    private delegate bool MonitorEnumProc(IntPtr hMonitor, IntPtr hdc, ref RECT rect, IntPtr data);

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAPINFOHEADER
    {
        public uint biSize;
        public int biWidth;
        public int biHeight;
        public ushort biPlanes;
        public ushort biBitCount;
        public uint biCompression;
        public uint biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public uint biClrUsed;
        public uint biClrImportant;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MONITORINFO
    {
        public uint cbSize;
        public RECT rcMonitor;
        public RECT rcWork;
        public uint dwFlags;
    }

    private sealed class DpiScope(IntPtr previous) : IDisposable
    {
        public void Dispose()
        {
            if (previous != IntPtr.Zero)
            {
                SetThreadDpiAwarenessContext(previous);
            }
        }
    }
}
