using System.Runtime.InteropServices;

namespace MinimalAD.UI.Performance;

/// <summary>
/// Tells when another window comes to the front, or a taskbar moves, appears or disappears. The events arrive in the
/// message queue of the thread that creates this; Explorer does not wait for them, and nothing is loaded into it.
/// </summary>
internal sealed class TaskbarFollower : IDisposable
{
    private const uint EventForeground = 0x0003;
    private const uint EventShow = 0x8002;
    private const uint EventHide = 0x8003;
    private const uint EventLocationChange = 0x800B;
    private const uint OutOfContext = 0x0000;
    private const uint SkipOwnProcess = 0x0002;

    private delegate void WinEventProc(IntPtr hook, uint ev, IntPtr hwnd, int obj, int child, uint thread, uint time);

    // Windows calls it as long as the hooks exist, so it must not be collected.
    private readonly WinEventProc _callback;
    private readonly List<IntPtr> _hooks = new();

    public TaskbarFollower(IntPtr taskbar, Action changed)
    {
        Taskbar = taskbar;
        _callback = (_, ev, hwnd, obj, _, _, _) =>
        {
            if (ev == EventForeground || (obj == 0 && hwnd == taskbar))
            {
                changed();
            }
        };
        Add(EventForeground, EventForeground, 0, 0);
        uint thread = GetWindowThreadProcessId(taskbar, out uint process);
        if (thread != 0)
        {
            Add(EventShow, EventHide, process, thread);
            Add(EventLocationChange, EventLocationChange, process, thread);
        }
    }

    public IntPtr Taskbar { get; }

    private void Add(uint first, uint last, uint process, uint thread)
    {
        IntPtr hook = SetWinEventHook(first, last, IntPtr.Zero, _callback, process, thread, OutOfContext | SkipOwnProcess);
        if (hook != IntPtr.Zero)
        {
            _hooks.Add(hook);
        }
    }

    public void Dispose()
    {
        foreach (var hook in _hooks)
        {
            UnhookWinEvent(hook);
        }
        _hooks.Clear();
    }

    [DllImport("user32.dll")]
    private static extern IntPtr SetWinEventHook(uint eventMin, uint eventMax, IntPtr module, WinEventProc callback,
        uint process, uint thread, uint flags);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool UnhookWinEvent(IntPtr hook);

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
}
