using System.Windows.Input;
using System.Windows.Interop;

namespace MinimalAD.UI.Screenshot;

/// <summary>A key combination that works in every program. The user can change it, and the choice is kept.</summary>
internal sealed class GlobalHotkey : IDisposable
{
    private const int Id = 0x4D41;
    private static readonly IntPtr HWND_MESSAGE = new(-3);

    private readonly string _registryValueName;
    private readonly Action _pressed;
    private readonly HwndSource _window;

    public GlobalHotkey(string registryValueName, ScreenshotHotkey defaultValue, Action pressed)
    {
        _registryValueName = registryValueName;
        _pressed = pressed;
        Default = defaultValue;
        _window = new HwndSource(new HwndSourceParameters("MinimalAD." + registryValueName)
        {
            ParentWindow = HWND_MESSAGE,
            WindowStyle = 0
        });
        _window.AddHook(OnMessage);
        Value = ScreenshotHotkey.Load(registryValueName, defaultValue);
        Register(Value);
    }

    public ScreenshotHotkey Default { get; }

    public ScreenshotHotkey Value { get; private set; }

    /// <summary>False when another program already owns the combination; the menu and buttons still work.</summary>
    public bool IsRegistered { get; private set; }

    /// <summary>What to show next to a menu item, or null while the hotkey does not work.</summary>
    public string? DisplayText => IsRegistered ? Value.DisplayText : null;

    /// <summary>Makes the combination work until the next call, without keeping it. False if another program owns it.</summary>
    public bool Register(ScreenshotHotkey hotkey)
    {
        Suspend();
        // ModifierKeys has the same values as the Win32 MOD_ flags.
        IsRegistered = ScreenshotWin32.RegisterHotKey(_window.Handle, Id,
            (uint)hotkey.Modifiers | ScreenshotWin32.MOD_NOREPEAT, (uint)KeyInterop.VirtualKeyFromKey(hotkey.Key));
        return IsRegistered;
    }

    public void Suspend()
    {
        if (IsRegistered)
        {
            ScreenshotWin32.UnregisterHotKey(_window.Handle, Id);
            IsRegistered = false;
        }
    }

    /// <summary>Keeps the combination that was registered last.</summary>
    public void Save(ScreenshotHotkey hotkey)
    {
        Value = hotkey;
        hotkey.Save(_registryValueName);
    }

    public void Dispose()
    {
        Suspend();
        _window.Dispose();
    }

    private IntPtr OnMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (msg == ScreenshotWin32.WM_HOTKEY && wParam.ToInt32() == Id)
        {
            handled = true;
            _pressed();
        }
        return IntPtr.Zero;
    }
}
