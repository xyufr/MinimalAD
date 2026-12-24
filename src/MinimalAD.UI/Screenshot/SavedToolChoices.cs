using Microsoft.Win32;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>Keeps the annotation options per user, next to the theme.</summary>
internal static class SavedToolChoices
{
    private const string RegistryValueName = "ScreenshotTools";

    public static ToolChoices Load()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
            return ToolChoices.Parse(key?.GetValue(RegistryValueName) as string);
        }
        catch
        {
            return new ToolChoices();
        }
    }

    public static void Save(ToolChoices choices)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(RegistryValueName, choices.ToText(), RegistryValueKind.String);
        }
        catch { }
    }
}
