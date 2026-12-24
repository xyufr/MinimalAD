using Microsoft.Win32;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Whether a screenshot with the shortcut starts with the active window selected. On unless the user turned it off.
/// Kept per user, next to the theme.
/// </summary>
internal static class SavedWindowSelection
{
    private const string RegistryValueName = "ScreenshotSelectWindow";

    public static bool IsOn
    {
        get
        {
            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
                return key?.GetValue(RegistryValueName) is not 0;
            }
            catch
            {
                return true;
            }
        }
    }

    public static void Save(bool on)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(RegistryValueName, on ? 1 : 0, RegistryValueKind.DWord);
        }
        catch { }
    }
}
