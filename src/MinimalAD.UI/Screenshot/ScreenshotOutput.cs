using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;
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
        string? path = AskPath(owner, "PNG (*.png)|*.png|JPEG (*.jpg)|*.jpg;*.jpeg|BMP (*.bmp)|*.bmp|PDF (*.pdf)|*.pdf", ".png");
        if (path is null)
        {
            return false;
        }
        // Tall pictures take a few seconds.
        Mouse.OverrideCursor = System.Windows.Input.Cursors.Wait;
        try
        {
            Write(path, image);
            return true;
        }
        catch (Exception ex) when (IsWriteError(ex))
        {
            Mouse.OverrideCursor = null;
            ShowError(owner, LocalizationManager.Format("ShotSaveFailedFmt", ex.Message));
            return false;
        }
        finally
        {
            Mouse.OverrideCursor = null;
        }
    }

    public static string? AskPdfPath(Window owner) => AskPath(owner, "PDF (*.pdf)|*.pdf", ".pdf");

    /// <summary>Writes on another thread and shows the error if it fails.</summary>
    public static async Task<bool> TryWriteAsync(Window owner, Action write)
    {
        try
        {
            await Task.Run(write);
            return true;
        }
        catch (Exception ex) when (IsWriteError(ex))
        {
            ShowError(owner, LocalizationManager.Format("ShotSaveFailedFmt", ex.Message));
            return false;
        }
    }

    private static string? AskPath(Window owner, string filter, string extension)
    {
        var dialog = new Microsoft.Win32.SaveFileDialog
        {
            Title = LocalizationManager.Get("ShotSaveTitle"),
            Filter = filter,
            DefaultExt = extension,
            AddExtension = true,
            FileName = $"MinimalAD_{DateTime.Now:yyyyMMdd_HHmmss}{extension}",
            InitialDirectory = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory)
        };
        return dialog.ShowDialog(owner) == true ? dialog.FileName : null;
    }

    // Some formats limit the size: JPEG, for example, allows 65535 rows.
    private static bool IsWriteError(Exception ex) => ex is IOException or UnauthorizedAccessException or ExternalException
        or ArgumentException or NotSupportedException or InvalidOperationException or OverflowException or OutOfMemoryException;

    internal static void Write(string path, BitmapSource image)
    {
        string extension = Path.GetExtension(path).ToLowerInvariant();
        if (extension == ".pdf")
        {
            var bgr = image.Format == PixelFormats.Bgr24 ? image : new FormatConvertedBitmap(image, PixelFormats.Bgr24, null, 0);
            using var pdf = File.Create(path);
            PdfImageWriter.Write(pdf, bgr.PixelWidth, bgr.PixelHeight, (y, row) =>
                bgr.CopyPixels(new Int32Rect(0, y, bgr.PixelWidth, 1), row, row.Length, 0));
            return;
        }

        BitmapEncoder encoder = extension switch
        {
            ".jpg" or ".jpeg" => new JpegBitmapEncoder { QualityLevel = 95 },
            ".bmp" => new BmpBitmapEncoder(),
            _ => new PngBitmapEncoder()
        };
        encoder.Frames.Add(BitmapFrame.Create(image));
        using var file = File.Create(path);
        encoder.Save(file);
    }

    private static void ShowError(Window owner, string message) =>
        System.Windows.MessageBox.Show(owner, message, "MinimalAD", MessageBoxButton.OK, MessageBoxImage.Warning);
}
