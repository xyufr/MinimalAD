using System.ComponentModel;
using System.Windows;
using System.Windows.Input;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>Shows a scrolling screenshot for saving as a picture or PDF, or copying. Very long ones are PDF only.</summary>
internal partial class ScrollResultWindow : Window
{
    private readonly ScrollStitcher _picture;
    private readonly bool _pdfOnly;
    private bool _saving;

    public ScrollResultWindow(ScrollStitcher picture, string? noteKey)
    {
        InitializeComponent();
        _picture = picture;
        _pdfOnly = ScrollPicture.IsPdfOnly(picture);
        Preview.ItemsSource = ScrollPicture.CreateSlices(picture);
        StatusText.Text = $"{picture.Width} × {picture.Height}";
        if (_pdfOnly)
        {
            SaveImageButton.Visibility = CopyButton.Visibility = Visibility.Collapsed;
            noteKey ??= "ShotScrollPdfOnly";
        }
        if (noteKey is not null)
        {
            NoteText.Text = LocalizationManager.Get(noteKey);
            NoteText.Visibility = Visibility.Visible;
        }
        SourceInitialized += (_, _) => ThemeManager.ApplyWindowChrome(this);
        MemorySaver.Attach(this);
        Loaded += (_, _) => Preview.Focus();
    }

    private void OnSaveImageClick(object sender, RoutedEventArgs e) => SaveImage();

    private async void OnSavePdfClick(object sender, RoutedEventArgs e) => await SavePdfAsync();

    private void SaveImage()
    {
        if (ScreenshotOutput.Save(this, ScrollPicture.ToImage(_picture)))
        {
            Close();
        }
    }

    private async Task SavePdfAsync()
    {
        if (ScreenshotOutput.AskPdfPath(this) is not { } path)
        {
            return;
        }
        // Hundreds of pages can take a minute.
        _saving = true;
        Buttons.IsEnabled = false;
        StatusText.Text = LocalizationManager.Get("ShotSaving");
        bool saved = await ScreenshotOutput.TryWriteAsync(this, () => ScrollPicture.WritePdf(_picture, path));
        _saving = false;
        if (saved)
        {
            Close();
            return;
        }
        Buttons.IsEnabled = true;
        StatusText.Text = $"{_picture.Width} × {_picture.Height}";
    }

    private void OnCopyClick(object sender, RoutedEventArgs e) => Copy();

    private void Copy()
    {
        if (ScreenshotOutput.Copy(this, ScrollPicture.ToImage(_picture)))
        {
            StatusText.Text = LocalizationManager.Get("ShotColorCopied");
        }
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();

    protected override void OnClosing(CancelEventArgs e)
    {
        // Closing now would leave the user without knowing whether the file is complete.
        e.Cancel = _saving;
        base.OnClosing(e);
    }

    protected override async void OnKeyDown(System.Windows.Input.KeyEventArgs e)
    {
        base.OnKeyDown(e);
        bool ctrl = Keyboard.Modifiers == ModifierKeys.Control;
        if (_saving)
        {
            return;
        }
        if (e.Key == Key.Escape)
        {
            Close();
        }
        else if (ctrl && e.Key == Key.S)
        {
            if (_pdfOnly)
            {
                await SavePdfAsync();
            }
            else
            {
                SaveImage();
            }
        }
        else if (ctrl && e.Key == Key.C && !_pdfOnly)
        {
            Copy();
        }
    }
}
