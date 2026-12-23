using System.Windows;
using System.Windows.Input;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>Lets the user press the key combination that starts a screenshot.</summary>
internal partial class ScreenshotSettingsWindow : Window
{
    private readonly Func<ScreenshotHotkey, bool> _tryApply;
    private ScreenshotHotkey _hotkey;

    /// <param name="tryApply">Registers and saves the hotkey; false when another program owns it.</param>
    public ScreenshotSettingsWindow(ScreenshotHotkey current, Func<ScreenshotHotkey, bool> tryApply)
    {
        InitializeComponent();
        _tryApply = tryApply;
        _hotkey = current;
        ShowHotkey(current);
        SourceInitialized += (_, _) => ThemeManager.ApplyWindowChrome(this);
        Loaded += (_, _) => HotkeyBox.Focus();
    }

    private void ShowHotkey(ScreenshotHotkey hotkey)
    {
        _hotkey = hotkey;
        HotkeyText.Text = hotkey.DisplayText;
        ShowError(null);
    }

    private void ShowError(string? message)
    {
        ErrorText.Text = message;
        ErrorBox.Visibility = message is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OnHotkeyBoxMouseDown(object sender, MouseButtonEventArgs e) => HotkeyBox.Focus();

    private void OnHotkeyKeyDown(object sender, System.Windows.Input.KeyEventArgs e)
    {
        var modifiers = Keyboard.Modifiers;
        // Alt combinations and F10 arrive as Key.System.
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if (modifiers == ModifierKeys.None && key is Key.Escape or Key.Tab or Key.Enter)
        {
            return;
        }
        if (key == Key.Tab || (key == Key.F4 && modifiers == ModifierKeys.Alt))
        {
            // Leave Shift+Tab and Alt+F4 to the window.
            return;
        }

        e.Handled = true;
        if (key is Key.LeftCtrl or Key.RightCtrl or Key.LeftAlt or Key.RightAlt or Key.LeftShift or Key.RightShift)
        {
            HotkeyText.Text = ScreenshotHotkey.FormatModifiers(modifiers) + "...";
            return;
        }
        Record(new ScreenshotHotkey(modifiers, key));
    }

    private void OnHotkeyKeyUp(object sender, System.Windows.Input.KeyEventArgs e)
    {
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if (key == Key.Snapshot)
        {
            // Windows only reports the release of Print Screen.
            e.Handled = true;
            Record(new ScreenshotHotkey(Keyboard.Modifiers, key));
        }
        else if (Keyboard.Modifiers == ModifierKeys.None)
        {
            // Modifiers released without another key: show the unchanged choice again.
            HotkeyText.Text = _hotkey.DisplayText;
        }
    }

    private void Record(ScreenshotHotkey hotkey)
    {
        if (hotkey.IsAllowed)
        {
            ShowHotkey(hotkey);
        }
        else
        {
            HotkeyText.Text = _hotkey.DisplayText;
            ShowError(LocalizationManager.Get("ShotHotkeyNotAllowed"));
        }
    }

    private void OnDefaultClick(object sender, RoutedEventArgs e) => ShowHotkey(ScreenshotHotkey.Default);

    private void OnSaveClick(object sender, RoutedEventArgs e)
    {
        if (_tryApply(_hotkey))
        {
            DialogResult = true;
        }
        else
        {
            ShowError(LocalizationManager.Format("ShotHotkeyInUseFmt", _hotkey.DisplayText));
            // Ready for the next attempt without another click.
            HotkeyBox.Focus();
        }
    }
}
