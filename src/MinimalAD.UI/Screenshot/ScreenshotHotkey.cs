using System.Windows.Input;
using Microsoft.Win32;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Global key combination that starts a screenshot or a recording. Saved per user next to the theme, for the reason given in
/// <see cref="ThemeManager"/>.
/// </summary>
internal sealed record ScreenshotHotkey(ModifierKeys Modifiers, Key Key)
{
    public static readonly ScreenshotHotkey Default = new(ModifierKeys.None, Key.F1);
    public static readonly ScreenshotHotkey RecordingDefault = new(ModifierKeys.Control, Key.F1);

    /// <summary>
    /// A global hotkey is taken away from every other program, so keys used for typing need Ctrl or Alt.
    /// </summary>
    public bool IsAllowed => Key switch
    {
        >= Key.F1 and <= Key.F24 or Key.Snapshot or Key.Pause or Key.Scroll => true,
        >= Key.A and <= Key.Z or >= Key.D0 and <= Key.D9 or >= Key.NumPad0 and <= Key.NumPad9 or Key.Insert =>
            (Modifiers & (ModifierKeys.Control | ModifierKeys.Alt)) != 0,
        _ => false
    };

    public string DisplayText
    {
        get
        {
            string key = Key switch
            {
                Key.Snapshot => "PrtSc",
                Key.Scroll => "Scroll Lock",
                >= Key.D0 and <= Key.D9 => ((int)(Key - Key.D0)).ToString(),
                _ => Key.ToString()
            };
            return FormatModifiers(Modifiers) + key;
        }
    }

    public static string FormatModifiers(ModifierKeys modifiers) =>
        (modifiers.HasFlag(ModifierKeys.Control) ? "Ctrl+" : "") +
        (modifiers.HasFlag(ModifierKeys.Alt) ? "Alt+" : "") +
        (modifiers.HasFlag(ModifierKeys.Shift) ? "Shift+" : "");

    public static ScreenshotHotkey Load(string registryValueName, ScreenshotHotkey defaultValue)
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
            if (key?.GetValue(registryValueName) is string text &&
                text.Split('|') is [var modifierText, var keyText] &&
                Enum.TryParse(modifierText, out ModifierKeys modifiers) &&
                Enum.TryParse(keyText, out Key parsedKey) &&
                new ScreenshotHotkey(modifiers, parsedKey) is { IsAllowed: true } hotkey)
            {
                return hotkey;
            }
        }
        catch { }
        return defaultValue;
    }

    public void Save(string registryValueName)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(registryValueName, $"{Modifiers}|{Key}", RegistryValueKind.String);
        }
        catch { }
    }
}
