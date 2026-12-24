using System.ComponentModel;
using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Copies an area of the screen, including the mouse pointer, again and again into the same memory.
/// Use it on one thread that works in physical pixels.
/// </summary>
internal sealed unsafe class ScreenFrameSource : IDisposable
{
    private const uint SRCCOPY = 0x00CC0020;
    private const int HALFTONE = 4;
    private const int CURSOR_SHOWING = 1;
    private const uint DI_NORMAL = 3;

    private readonly PixelRect _area;
    private readonly VideoFormat _format;
    private readonly Surface _screen;
    private readonly Surface? _scaled;

    public ScreenFrameSource(PixelRect area, VideoFormat format)
    {
        bool scale = format.Width < area.Width - 1 || format.Height < area.Height - 1;
        _area = scale ? area : area with { Width = format.Width, Height = format.Height };
        _format = format;
        _screen = new Surface(_area.Width, _area.Height);
        try
        {
            _scaled = scale ? new Surface(format.Width, format.Height) : null;
        }
        catch
        {
            _screen.Dispose();
            throw;
        }
    }

    /// <summary>32-bit BGR rows from top to bottom in the size of the video.</summary>
    public IntPtr Pixels => (_scaled ?? _screen).Bits;

    /// <summary>False while the screen cannot be read, for example when it is locked; the last picture then stays.</summary>
    /// <param name="effects">Null leaves the mouse effects out.</param>
    /// <param name="held">Color of the mouse button that is held down, if any.</param>
    /// <param name="now">Position in the video.</param>
    public bool Capture(PointerEffects? effects, uint? held, TimeSpan now)
    {
        IntPtr desktop = GetDC(IntPtr.Zero);
        if (desktop == IntPtr.Zero)
        {
            return false;
        }
        try
        {
            if (!BitBlt(_screen.Dc, 0, 0, _area.Width, _area.Height, desktop, _area.X, _area.Y, SRCCOPY))
            {
                return false;
            }
        }
        finally
        {
            ReleaseDC(IntPtr.Zero, desktop);
        }
        DrawPointer(effects, held, now);
        if (_scaled is not null)
        {
            SetStretchBltMode(_scaled.Dc, HALFTONE);
            StretchBlt(_scaled.Dc, 0, 0, _format.Width, _format.Height, _screen.Dc, 0, 0, _area.Width, _area.Height, SRCCOPY);
        }
        // GDI may still be drawing; the memory is read directly.
        GdiFlush();
        return true;
    }

    private void DrawPointer(PointerEffects? effects, uint? held, TimeSpan now)
    {
        var cursor = new CURSORINFO { cbSize = Marshal.SizeOf<CURSORINFO>() };
        bool visible = GetCursorInfo(ref cursor) && cursor.flags == CURSOR_SHOWING;
        if (effects is not null)
        {
            // Below the pointer. GDI may still be drawing; the memory is changed directly.
            GdiFlush();
            effects.Draw(new Span<uint>((void*)_screen.Bits, _area.Width * _area.Height), _area.Width, _area.Height,
                visible ? (cursor.x - _area.X, cursor.y - _area.Y) : null, held, now);
        }
        if (!visible || !GetIconInfo(cursor.hCursor, out var icon))
        {
            return;
        }
        if (icon.hbmMask != IntPtr.Zero) DeleteObject(icon.hbmMask);
        if (icon.hbmColor != IntPtr.Zero) DeleteObject(icon.hbmColor);
        DrawIconEx(_screen.Dc, cursor.x - _area.X - icon.xHotspot, cursor.y - _area.Y - icon.yHotspot,
            cursor.hCursor, 0, 0, 0, IntPtr.Zero, DI_NORMAL);
    }

    public void Dispose()
    {
        _screen.Dispose();
        _scaled?.Dispose();
    }

    /// <summary>Memory that GDI can draw into.</summary>
    private sealed class Surface : IDisposable
    {
        private readonly IntPtr _bitmap;
        private readonly IntPtr _oldBitmap;

        public Surface(int width, int height)
        {
            Dc = CreateCompatibleDC(IntPtr.Zero);
            var header = new BITMAPINFOHEADER
            {
                biSize = Marshal.SizeOf<BITMAPINFOHEADER>(),
                biWidth = width,
                biHeight = -height, // top-down
                biPlanes = 1,
                biBitCount = 32
            };
            _bitmap = CreateDIBSection(Dc, ref header, 0, out IntPtr bits, IntPtr.Zero, 0);
            if (Dc == IntPtr.Zero || _bitmap == IntPtr.Zero)
            {
                int error = Marshal.GetLastWin32Error();
                if (Dc != IntPtr.Zero) DeleteDC(Dc);
                throw new Win32Exception(error);
            }
            Bits = bits;
            _oldBitmap = SelectObject(Dc, _bitmap);
        }

        public IntPtr Dc { get; }
        public IntPtr Bits { get; }

        public void Dispose()
        {
            SelectObject(Dc, _oldBitmap);
            DeleteObject(_bitmap);
            DeleteDC(Dc);
        }
    }

    [DllImport("user32.dll")]
    private static extern IntPtr GetDC(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetCursorInfo(ref CURSORINFO info);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetIconInfo(IntPtr hIcon, out ICONINFO info);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DrawIconEx(IntPtr hdc, int x, int y, IntPtr hIcon, int width, int height, uint step, IntPtr brush, uint flags);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteDC(IntPtr hdc);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateDIBSection(IntPtr hdc, ref BITMAPINFOHEADER header, uint usage, out IntPtr bits, IntPtr section, uint offset);

    [DllImport("gdi32.dll")]
    private static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteObject(IntPtr obj);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool BitBlt(IntPtr target, int x, int y, int width, int height, IntPtr source, int sourceX, int sourceY, uint rop);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool StretchBlt(IntPtr target, int x, int y, int width, int height,
        IntPtr source, int sourceX, int sourceY, int sourceWidth, int sourceHeight, uint rop);

    [DllImport("gdi32.dll")]
    private static extern int SetStretchBltMode(IntPtr hdc, int mode);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GdiFlush();

    [StructLayout(LayoutKind.Sequential)]
    private struct CURSORINFO
    {
        public int cbSize;
        public int flags;
        public IntPtr hCursor;
        public int x;
        public int y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ICONINFO
    {
        public int fIcon;
        public int xHotspot;
        public int yHotspot;
        public IntPtr hbmMask;
        public IntPtr hbmColor;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAPINFOHEADER
    {
        public int biSize;
        public int biWidth;
        public int biHeight;
        public short biPlanes;
        public short biBitCount;
        public int biCompression;
        public int biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public int biClrUsed;
        public int biClrImportant;
    }
}
