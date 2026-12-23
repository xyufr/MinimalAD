using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Screenshot kept on top of other windows. Drag to move, mouse wheel to zoom, double-click or Esc to close,
/// right-click for copy, save and text recognition.
/// </summary>
internal sealed class PinnedImageWindow : Window
{
    private const double MinZoom = 0.2;
    private const double MaxZoom = 5;

    private readonly BitmapSource _image;
    private double _zoom = 1;

    private PinnedImageWindow(BitmapSource image)
    {
        _image = image;
        Title = "MinimalAD";
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        Topmost = true;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Cursor = System.Windows.Input.Cursors.SizeAll;

        var picture = new System.Windows.Controls.Image { Source = image, Stretch = Stretch.Fill };
        RenderOptions.SetBitmapScalingMode(picture, BitmapScalingMode.HighQuality);
        var outline = new Border
        {
            BorderBrush = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x1A, 0x82, 0xFF)),
            BorderThickness = new Thickness(1)
        };
        Content = new Grid { Children = { picture, outline } };

        ContextMenu = new ContextMenu
        {
            Items =
            {
                CreateMenuItem("ShotCopy", () => ScreenshotOutput.Copy(this, _image)),
                CreateMenuItem("ShotSave", () => ScreenshotOutput.Save(this, _image)),
                CreateMenuItem("ShotOcr", () => TextRequested?.Invoke(_image)),
                new Separator(),
                CreateMenuItem("ShotClose", Close)
            }
        };
    }

    /// <summary>Raised with the picture whose text the user wants to read.</summary>
    public event Action<BitmapSource>? TextRequested;

    /// <summary>Opens the picture at its original place on screen, given in physical pixels.</summary>
    public static PinnedImageWindow Open(BitmapSource image, int screenX, int screenY)
    {
        var window = new PinnedImageWindow(image);
        var bounds = new PixelRect(screenX, screenY, image.PixelWidth, image.PixelHeight);
        using (ScreenshotWin32.UsePhysicalPixels())
        {
            IntPtr handle = new WindowInteropHelper(window).EnsureHandle();
            ScreenshotWin32.PlaceTopmost(handle, bounds);
            window.Show();
            ScreenshotWin32.PlaceTopmost(handle, bounds);
        }
        return window;
    }

    protected override void OnMouseLeftButtonDown(MouseButtonEventArgs e)
    {
        base.OnMouseLeftButtonDown(e);
        if (e.ClickCount == 2)
        {
            Close();
        }
        else if (e.ButtonState == MouseButtonState.Pressed)
        {
            DragMove();
        }
    }

    protected override void OnMouseWheel(MouseWheelEventArgs e)
    {
        base.OnMouseWheel(e);
        double previous = _zoom;
        _zoom = Math.Clamp(_zoom * (e.Delta > 0 ? 1.1 : 1 / 1.1), MinZoom, MaxZoom);

        // Keep the point under the cursor in place.
        var anchor = e.GetPosition(this);
        double ratio = _zoom / previous;
        Left -= anchor.X * (ratio - 1);
        Top -= anchor.Y * (ratio - 1);
        Width = ActualWidth * ratio;
        Height = ActualHeight * ratio;
    }

    protected override void OnKeyDown(System.Windows.Input.KeyEventArgs e)
    {
        base.OnKeyDown(e);
        bool ctrl = Keyboard.Modifiers == ModifierKeys.Control;
        if (e.Key == Key.Escape)
        {
            Close();
        }
        else if (ctrl && e.Key == Key.C)
        {
            ScreenshotOutput.Copy(this, _image);
        }
        else if (ctrl && e.Key == Key.S)
        {
            ScreenshotOutput.Save(this, _image);
        }
    }

    private static MenuItem CreateMenuItem(string textKey, Action action)
    {
        var item = new MenuItem();
        item.SetResourceReference(HeaderedItemsControl.HeaderProperty, textKey);
        item.Click += (_, _) => action();
        return item;
    }

    private static MenuItem CreateMenuItem(string textKey, Func<bool> action) =>
        CreateMenuItem(textKey, () => { action(); });
}
