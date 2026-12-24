using System.Windows;
using System.Windows.Input;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Lets the user press the key combinations for screenshots and recordings and choose where both are saved.
/// </summary>
internal partial class ScreenshotSettingsWindow : Window
{
    /// <summary>One of the boxes that record a key combination.</summary>
    private sealed class HotkeyField(GlobalHotkey hotkey, FrameworkElement box, System.Windows.Controls.TextBlock text, string inUseKey)
    {
        public GlobalHotkey Hotkey { get; } = hotkey;
        public FrameworkElement Box { get; } = box;
        public System.Windows.Controls.TextBlock Text { get; } = text;
        public string InUseKey { get; } = inUseKey;
        public ScreenshotHotkey Chosen { get; set; } = hotkey.Value;
        public bool IsChanged => Chosen != Hotkey.Value;
    }

    private readonly HotkeyField _screenshot;
    private readonly HotkeyField _recording;

    public ScreenshotSettingsWindow(GlobalHotkey screenshot, GlobalHotkey recording)
    {
        InitializeComponent();
        _screenshot = new HotkeyField(screenshot, HotkeyBox, HotkeyText, "ShotHotkeyInUseFmt");
        _recording = new HotkeyField(recording, RecordHotkeyBox, RecordHotkeyText, "RecordHotkeyInUseFmt");
        ShowHotkey(_screenshot, screenshot.Value);
        ShowHotkey(_recording, recording.Value);
        SelectWindowCheck.IsChecked = SavedWindowSelection.IsOn;
        ScreenshotFolderText.Text = SaveFolder.Screenshots.Chosen;
        RecordingFolderText.Text = SaveFolder.Recordings.Chosen;
        SourceInitialized += (_, _) => ThemeManager.ApplyWindowChrome(this);
        Loaded += (_, _) =>
        {
            // Otherwise pressing a current hotkey would start a screenshot or recording instead of being recorded.
            SuspendHotkeys();
            HotkeyBox.Focus();
        };
        Closed += (_, _) =>
        {
            if (DialogResult != true)
            {
                _screenshot.Hotkey.Register(_screenshot.Hotkey.Value);
                _recording.Hotkey.Register(_recording.Hotkey.Value);
            }
        };
    }

    private void SuspendHotkeys()
    {
        _screenshot.Hotkey.Suspend();
        _recording.Hotkey.Suspend();
    }

    private HotkeyField FieldOf(object box) => box == RecordHotkeyBox ? _recording : _screenshot;

    private void ShowHotkey(HotkeyField field, ScreenshotHotkey hotkey)
    {
        field.Chosen = hotkey;
        field.Text.Text = hotkey.DisplayText;
        ShowError(null);
    }

    private void ShowError(string? message)
    {
        ErrorText.Text = message;
        ErrorBox.Visibility = message is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OnHotkeyBoxMouseDown(object sender, MouseButtonEventArgs e) => ((UIElement)sender).Focus();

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
            FieldOf(sender).Text.Text = ScreenshotHotkey.FormatModifiers(modifiers) + "...";
            return;
        }
        Record(FieldOf(sender), new ScreenshotHotkey(modifiers, key));
    }

    private void OnHotkeyKeyUp(object sender, System.Windows.Input.KeyEventArgs e)
    {
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if (key == Key.Snapshot)
        {
            // Windows only reports the release of Print Screen.
            e.Handled = true;
            Record(FieldOf(sender), new ScreenshotHotkey(Keyboard.Modifiers, key));
        }
        else if (Keyboard.Modifiers == ModifierKeys.None)
        {
            // Modifiers released without another key: show the unchanged choice again.
            FieldOf(sender).Text.Text = FieldOf(sender).Chosen.DisplayText;
        }
    }

    private void Record(HotkeyField field, ScreenshotHotkey hotkey)
    {
        if (hotkey.IsAllowed)
        {
            ShowHotkey(field, hotkey);
        }
        else
        {
            field.Text.Text = field.Chosen.DisplayText;
            ShowError(LocalizationManager.Get("ShotHotkeyNotAllowed"));
        }
    }

    private void OnHotkeyDefaultClick(object sender, RoutedEventArgs e) => ShowHotkey(_screenshot, _screenshot.Hotkey.Default);
    private void OnRecordHotkeyDefaultClick(object sender, RoutedEventArgs e) => ShowHotkey(_recording, _recording.Hotkey.Default);

    private void OnScreenshotChangeClick(object sender, RoutedEventArgs e) => ChooseFolder(ScreenshotFolderText, "SaveFolderScreenshots");
    private void OnScreenshotDefaultClick(object sender, RoutedEventArgs e) => ShowFolder(ScreenshotFolderText, SaveFolder.Desktop);
    private void OnRecordingChangeClick(object sender, RoutedEventArgs e) => ChooseFolder(RecordingFolderText, "SaveFolderRecordings");
    private void OnRecordingDefaultClick(object sender, RoutedEventArgs e) => ShowFolder(RecordingFolderText, SaveFolder.Desktop);

    private void ChooseFolder(System.Windows.Controls.TextBlock target, string titleKey)
    {
        var dialog = new Microsoft.Win32.OpenFolderDialog
        {
            Title = LocalizationManager.Get(titleKey),
            InitialDirectory = System.IO.Directory.Exists(target.Text) ? target.Text : SaveFolder.Desktop
        };
        if (dialog.ShowDialog(this) == true)
        {
            ShowFolder(target, dialog.FolderName);
        }
    }

    /// <summary>Keeps the previous folder if files cannot be created in the new one.</summary>
    private void ShowFolder(System.Windows.Controls.TextBlock target, string folder)
    {
        bool writable = SaveFolder.IsWritable(folder);
        FolderErrorText.Text = writable ? null : LocalizationManager.Format("SaveFolderNotWritableFmt", folder);
        FolderErrorBox.Visibility = writable ? Visibility.Collapsed : Visibility.Visible;
        if (writable)
        {
            target.Text = folder;
        }
    }

    private void OnSaveClick(object sender, RoutedEventArgs e)
    {
        if (_screenshot.Chosen == _recording.Chosen)
        {
            ShowError(LocalizationManager.Get("HotkeysSame"));
            return;
        }
        bool selectWindow = SelectWindowCheck.IsChecked == true;
        bool changed = _screenshot.IsChanged || _recording.IsChanged || selectWindow != SavedWindowSelection.IsOn ||
            ScreenshotFolderText.Text != SaveFolder.Screenshots.Chosen || RecordingFolderText.Text != SaveFolder.Recordings.Chosen;
        foreach (var field in new[] { _screenshot, _recording })
        {
            // A hotkey that was already taken before must not prevent saving the other settings.
            if (!field.Hotkey.Register(field.Chosen) && (field.IsChanged || !changed))
            {
                SuspendHotkeys();
                ShowError(LocalizationManager.Format(field.InUseKey, field.Chosen.DisplayText));
                // Ready for the next attempt without another click.
                field.Box.Focus();
                return;
            }
        }
        _screenshot.Hotkey.Save(_screenshot.Chosen);
        _recording.Hotkey.Save(_recording.Chosen);
        SavedWindowSelection.Save(selectWindow);
        SaveFolder.Screenshots.Save(ScreenshotFolderText.Text);
        SaveFolder.Recordings.Save(RecordingFolderText.Text);
        DialogResult = true;
    }
}
