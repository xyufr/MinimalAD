using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media.Imaging;
using Microsoft.Win32;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>Recognizes the text in a screenshot and shows it for correcting and copying.</summary>
internal partial class TextResultWindow : Window
{
    private const string LanguageValueName = "OcrLanguage";

    private readonly BitmapSource _image;
    private CancellationTokenSource? _running;

    public TextResultWindow(BitmapSource image)
    {
        InitializeComponent();
        _image = image;
        SourceInitialized += (_, _) => ThemeManager.ApplyWindowChrome(this);
        Loaded += (_, _) => LoadLanguages();
        Closed += (_, _) => _running?.Cancel();
    }

    private void LoadLanguages()
    {
        try
        {
            var languages = WindowsOcr.GetLanguages();
            string? tag = OcrText.ChooseLanguage(languages.Select(l => l.Tag).ToArray(), LoadLanguage());
            if (tag is null)
            {
                LanguageCombo.IsEnabled = false;
                MessageText.Text = LocalizationManager.Get("ShotOcrNoLanguage");
                return;
            }
            LanguageCombo.ItemsSource = languages;
            // Starts the recognition.
            LanguageCombo.SelectedItem = languages.First(l => l.Tag == tag);
        }
        catch (Exception ex)
        {
            ShowFailure(ex);
        }
    }

    private async void OnLanguageChanged(object sender, SelectionChangedEventArgs e)
    {
        if (LanguageCombo.SelectedItem is not WindowsOcr.Language language)
        {
            return;
        }
        if (e.RemovedItems.Count > 0)
        {
            // Only a choice made by the user is remembered.
            SaveLanguage(language.Tag);
        }

        _running?.Cancel();
        using var current = _running = new CancellationTokenSource();
        ResultBox.Clear();
        ResultBox.IsReadOnly = true;
        MessageText.Text = LocalizationManager.Get("ShotOcrRunning");
        try
        {
            string text = await WindowsOcr.RecognizeAsync(_image, language.Tag, current.Token);
            if (current == _running && !current.IsCancellationRequested)
            {
                MessageText.Text = text.Length == 0 ? LocalizationManager.Get("ShotOcrEmpty") : null;
                ResultBox.Text = text;
                ResultBox.IsReadOnly = false;
                ResultBox.Focus();
            }
        }
        catch (OperationCanceledException)
        {
            // Another language was chosen or the window was closed.
        }
        catch (Exception ex)
        {
            if (current == _running)
            {
                ShowFailure(ex);
            }
        }
        finally
        {
            if (current == _running)
            {
                _running = null;
            }
        }
    }

    private void ShowFailure(Exception ex) =>
        MessageText.Text = LocalizationManager.Format("ShotOcrFailedFmt", ex.Message);

    private void OnTextChanged(object sender, TextChangedEventArgs e)
    {
        CopyButton.IsEnabled = ResultBox.Text.Length > 0;
        StatusText.Text = null;
        if (ResultBox.Text.Length > 0)
        {
            // The user may also type after nothing was found.
            MessageText.Text = null;
        }
    }

    private void OnCopyClick(object sender, RoutedEventArgs e)
    {
        if (ScreenshotOutput.CopyText(this, ResultBox.Text, "ShotOcrCopyFailedFmt"))
        {
            StatusText.Text = LocalizationManager.Get("ShotColorCopied");
        }
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();

    protected override void OnKeyDown(System.Windows.Input.KeyEventArgs e)
    {
        base.OnKeyDown(e);
        // An open language list handles Esc itself.
        if (e.Key == Key.Escape && !e.Handled)
        {
            Close();
        }
    }

    // Stored per user next to the theme, for the reason given in ThemeManager.
    private static string? LoadLanguage()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
            return key?.GetValue(LanguageValueName) as string;
        }
        catch
        {
            return null;
        }
    }

    private static void SaveLanguage(string tag)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(LanguageValueName, tag, RegistryValueKind.String);
        }
        catch { }
    }
}
