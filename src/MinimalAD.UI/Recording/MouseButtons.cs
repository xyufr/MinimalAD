using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Notices mouse clicks by asking for the button state with every picture. A global mouse hook would see the same,
/// but could slow the mouse down for the whole system. Use it on a thread that works in physical pixels.
/// </summary>
internal sealed class MouseButtons
{
    private const int VK_LBUTTON = 1;
    private const int VK_RBUTTON = 2;
    private const int SM_SWAPBUTTON = 23;
    private const uint GA_ROOT = 2;

    private bool _leftDown;
    private bool _rightDown;

    /// <summary>Color of the button that is held down, if any.</summary>
    public uint? Held => _leftDown ? PointerEffects.LeftColor : _rightDown ? PointerEffects.RightColor : null;

    /// <summary>
    /// Returns the buttons pressed since the last call and where. Clicks on <paramref name="ignoredWindow"/> do not count.
    /// </summary>
    public (bool Left, bool Right, int X, int Y) Read(IntPtr ignoredWindow)
    {
        // The state belongs to the physical buttons, which left-handed people can swap.
        bool swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        bool left = Pressed(swapped ? VK_RBUTTON : VK_LBUTTON, ref _leftDown);
        bool right = Pressed(swapped ? VK_LBUTTON : VK_RBUTTON, ref _rightDown);
        GetCursorPos(out var point);
        if ((left || right) && ignoredWindow != IntPtr.Zero && GetAncestor(WindowFromPoint(point), GA_ROOT) == ignoredWindow)
        {
            left = right = _leftDown = _rightDown = false;
        }
        return (left, right, point.X, point.Y);
    }

    private static bool Pressed(int button, ref bool down)
    {
        short state = GetAsyncKeyState(button);
        bool wasDown = down;
        down = state < 0;
        // The lowest bit also reports a tap that was shorter than the time between two calls.
        return (state & 1) != 0 || (down && !wasDown);
    }

    [DllImport("user32.dll")]
    private static extern short GetAsyncKeyState(int key);

    [DllImport("user32.dll")]
    private static extern int GetSystemMetrics(int index);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetCursorPos(out POINT point);

    [DllImport("user32.dll")]
    private static extern IntPtr WindowFromPoint(POINT point);

    [DllImport("user32.dll")]
    private static extern IntPtr GetAncestor(IntPtr window, uint flags);

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT
    {
        public int X;
        public int Y;
    }
}
