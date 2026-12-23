using System.Windows;
using System.Windows.Interop;
using System.Windows.Threading;

namespace MinimalAD.UI.Services;

/// <summary>Keeps memory low while the app sits in the tray, which is most of the time.</summary>
internal static class MemorySaver
{
    private static DispatcherTimer? _timer;

    /// <summary>
    /// Draws the window on the CPU, so the graphics driver does not reserve about 100 MB for it,
    /// and cleans up after the window is hidden. Call this in the window's constructor.
    /// </summary>
    public static void Attach(Window window)
    {
        window.SourceInitialized += (_, _) =>
        {
            if (HwndSource.FromHwnd(new WindowInteropHelper(window).Handle)?.CompositionTarget is { } target)
            {
                target.RenderMode = RenderMode.SoftwareOnly;
            }
        };
        window.IsVisibleChanged += (_, e) =>
        {
            if (e.NewValue is false)
            {
                CleanUpSoon();
            }
        };
    }

    /// <summary>
    /// Returns unused memory to Windows shortly after a window or screenshot closes. An idle app allocates
    /// too little for the garbage collector to do this by itself.
    /// </summary>
    public static void CleanUpSoon()
    {
        if (_timer is null)
        {
            _timer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(2) };
            _timer.Tick += (_, _) =>
            {
                _timer.Stop();
                Task.Run(() =>
                {
                    GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                    // Pictures and other native resources are only released by finalizers.
                    GC.WaitForPendingFinalizers();
                    GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, blocking: true, compacting: true);
                });
            };
        }
        // Restart the wait, so closing several windows cleans up once.
        _timer.Stop();
        _timer.Start();
    }
}
