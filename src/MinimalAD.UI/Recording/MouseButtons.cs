using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Notices mouse clicks in all programs through raw input. A global mouse hook would see the same, but could slow the
/// mouse down for the whole system. Create, use and dispose it on one thread that works in physical pixels.
/// </summary>
internal sealed class MouseButtons : IDisposable
{
    private const uint WM_INPUT = 0x00FF;
    private const uint PM_REMOVE = 1;
    private const uint RID_INPUT = 0x10000003;
    private const uint RIDEV_REMOVE = 0x1;
    private const uint RIDEV_INPUTSINK = 0x100;
    private const ushort RI_MOUSE_LEFT_BUTTON_DOWN = 0x1;
    private const ushort RI_MOUSE_RIGHT_BUTTON_DOWN = 0x4;
    private static readonly IntPtr HWND_MESSAGE = new(-3);
    private const int VK_LBUTTON = 1;
    private const int VK_RBUTTON = 2;
    private const int SM_SWAPBUTTON = 23;
    private const uint GA_ROOT = 2;

    private readonly IntPtr _window;
    private bool _leftDown;
    private bool _rightDown;

    public MouseButtons()
    {
        // Only a place for the messages; Read takes them out of the queue. Without it, only taps can be missed.
        _window = CreateWindowEx(0, "STATIC", null, 0, 0, 0, 0, 0, HWND_MESSAGE, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (_window != IntPtr.Zero)
        {
            Register(RIDEV_INPUTSINK, _window);
        }
    }

    public void Dispose()
    {
        if (_window != IntPtr.Zero)
        {
            Register(RIDEV_REMOVE, IntPtr.Zero);
            DestroyWindow(_window);
        }
    }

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
        // Afterwards, so that a press seen above is not reported again next time.
        ushort pressed = ReadPresses();
        left |= (pressed & (swapped ? RI_MOUSE_RIGHT_BUTTON_DOWN : RI_MOUSE_LEFT_BUTTON_DOWN)) != 0;
        right |= (pressed & (swapped ? RI_MOUSE_LEFT_BUTTON_DOWN : RI_MOUSE_RIGHT_BUTTON_DOWN)) != 0;
        GetCursorPos(out var point);
        if ((left || right) && ignoredWindow != IntPtr.Zero && GetAncestor(WindowFromPoint(point), GA_ROOT) == ignoredWindow)
        {
            left = right = _leftDown = _rightDown = false;
        }
        return (left, right, point.X, point.Y);
    }

    private static bool Pressed(int button, ref bool down)
    {
        bool wasDown = down;
        // The lowest bit is not used: it should report short taps, but is lost when another program asks first.
        down = GetAsyncKeyState(button) < 0;
        return down && !wasDown;
    }

    /// <summary>All buttons pressed since the last call, however short.</summary>
    private unsafe ushort ReadPresses()
    {
        ushort pressed = 0;
        while (_window != IntPtr.Zero && PeekMessage(out var message, _window, WM_INPUT, WM_INPUT, PM_REMOVE))
        {
            RAWMOUSEINPUT input;
            uint size = (uint)sizeof(RAWMOUSEINPUT);
            if (GetRawInputData(message.lParam, RID_INPUT, &input, ref size, (uint)sizeof(RAWINPUTHEADER)) != uint.MaxValue)
            {
                pressed |= input.ButtonFlags;
            }
            // Frees the data.
            DefWindowProc(_window, message.message, message.wParam, message.lParam);
        }
        return pressed;
    }

    private static void Register(uint flags, IntPtr window)
    {
        var mouse = new RAWINPUTDEVICE { UsagePage = 1, Usage = 2, Flags = flags, Target = window };
        RegisterRawInputDevices(ref mouse, 1, (uint)Marshal.SizeOf<RAWINPUTDEVICE>());
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "CreateWindowExW")]
    private static extern IntPtr CreateWindowEx(uint extendedStyle, string className, string? title, uint style,
        int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DestroyWindow(IntPtr window);

    [DllImport("user32.dll", EntryPoint = "DefWindowProcW")]
    private static extern IntPtr DefWindowProc(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", EntryPoint = "PeekMessageW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool PeekMessage(out MSG message, IntPtr window, uint first, uint last, uint remove);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RegisterRawInputDevices(ref RAWINPUTDEVICE device, uint count, uint size);

    [DllImport("user32.dll")]
    private static extern unsafe uint GetRawInputData(IntPtr input, uint command, void* data, ref uint size, uint headerSize);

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
    private struct RAWINPUTDEVICE
    {
        public ushort UsagePage;
        public ushort Usage;
        public uint Flags;
        public IntPtr Target;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RAWINPUTHEADER
    {
        public uint Type;
        public uint Size;
        public IntPtr Device;
        public IntPtr WParam;
    }

    /// <summary>RAWINPUT for a mouse.</summary>
    [StructLayout(LayoutKind.Sequential)]
    private struct RAWMOUSEINPUT
    {
        public RAWINPUTHEADER Header;
        public uint Flags;
        public ushort ButtonFlags;
        public ushort ButtonData;
        public uint RawButtons;
        public int LastX;
        public int LastY;
        public uint ExtraInformation;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MSG
    {
        public IntPtr hwnd;
        public uint message;
        public IntPtr wParam;
        public IntPtr lParam;
        public uint time;
        public POINT point;
        public uint lPrivate;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT
    {
        public int X;
        public int Y;
    }
}
