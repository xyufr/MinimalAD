using Microsoft.Win32;
using MinimalAD.Core.Recording;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Recording;

/// <summary>Keeps the mouse effect of the last recording per user, next to the theme.</summary>
internal static class SavedMouseEffect
{
    private const string RegistryValueName = "RecordingMouseEffect";

    public static MouseEffect Load()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
            if (Enum.TryParse(key?.GetValue(RegistryValueName) as string, out MouseEffect effect) && Enum.IsDefined(effect))
            {
                return effect;
            }
        }
        catch { }
        return MouseEffect.Colors;
    }

    public static void Save(MouseEffect effect)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(RegistryValueName, effect.ToString(), RegistryValueKind.String);
        }
        catch { }
    }
}
