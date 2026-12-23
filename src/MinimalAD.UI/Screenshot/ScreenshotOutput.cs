using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Media.Imaging;
using MinimalAD.UI.Localization;

namespace MinimalAD.UI.Screenshot;

/// <summary>Copy and save, shared by the overlay and pinned pictures. All return false if nothing was written.</summary>
internal static class ScreenshotOutput
{
    public static bool Copy(Window owner, BitmapSource image)
    {
        try
        {
            using var png = new MemoryStream();
            var encoder = new PngBitmapEncoder();
            encoder.Frames.Add(BitmapFrame.Create(image));
            encoder.Save(png);

            var data = new System.Windows.DataObject();
            data.SetImage(image);
            data.SetData("PNG", png);
            System.Windows.Clipboard.SetDataObject(data, copy: true);
            return true;
        }
        catch (ExternalException ex)
        {
            // Another application can hold the clipboard open.
            ShowError(owner, LocalizationManager.Format("ShotCopyFailedFmt", ex.Message));
            return false;
        }
    }

    public static bool CopyText(Window owner, string text, string errorKey)
    {
        try
        {
            System.Windows.Clipboard.SetDataObject(text, copy: true);
            return true;
        }
        catch (ExternalException ex)
        {
            ShowError(owner, LocalizationManager.Format(errorKey, ex.Message));
            return false;
        }
    }

    public static bool Save(Window owner, BitmapSource image)
    {
        var dialog = new Microsoft.Win32.SaveFileDialog
        {
            Title = LocalizationManager.Get("ShotSaveTitle"),
            Filter = "PNG (*.png)|*.png|JPEG (*.jpg)|*.jpg;*.jpeg|BMP (*.bmp)|*.bmp",
            DefaultExt = ".png",
            AddExtension = true,
            FileName = $"MinimalAD_{DateTime.Now:yyyyMMdd_HHmmss}.png",
            InitialDirectory = Environment.GetFolderPath(Environment.SpecialFolder.MyPictures)
        };
        if (dialog.ShowDialog(owner) != true)
        {
            return false;
        }

        BitmapEncoder encoder = Path.GetExtension(dialog.FileName).ToLowerInvariant() switch
        {
            ".jpg" or ".jpeg" => new JpegBitmapEncoder { QualityLevel = 95 },
            ".bmp" => new BmpBitmapEncoder(),
            _ => new PngBitmapEncoder()
        };
        encoder.Frames.Add(BitmapFrame.Create(image));
        try
        {
            using var file = File.Create(dialog.FileName);
            encoder.Save(file);
            return true;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            ShowError(owner, LocalizationManager.Format("ShotSaveFailedFmt", ex.Message));
            return false;
        }
    }

    private static void ShowError(Window owner, string message) =>
        System.Windows.MessageBox.Show(owner, message, "MinimalAD", MessageBoxButton.OK, MessageBoxImage.Warning);
}
