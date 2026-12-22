using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using Microsoft.Win32;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Performance;

namespace MinimalAD.UI.Themes;

public enum AppTheme
{
    Light,
    Sunny,
    Dark
}

public sealed record ThemeOption(AppTheme Theme, string DisplayName)
{
    // Screen readers announce ComboBox items through ToString().
    public override string ToString() => DisplayName;
}

/// <summary>
/// Swaps the application colour palette at runtime and remembers the choice per user.
/// The choice is stored in HKCU rather than config.json because that file is machine-wide and is rewritten by
/// MinimalADService, where an older installed service would drop settings it does not know about.
/// </summary>
public static class ThemeManager
{
    public const AppTheme DefaultTheme = AppTheme.Light;
    public const string SettingsRegPath = @"Software\MinimalAD";
    private const string ThemeValueName = "Theme";

    public static AppTheme CurrentTheme { get; private set; } = DefaultTheme;

    public static event Action<AppTheme>? ThemeChanged;

    public static IReadOnlyList<ThemeOption> GetOptions() =>
        Enum.GetValues<AppTheme>()
            .Select(t => new ThemeOption(t, LocalizationManager.Get($"Theme{t}")))
            .ToArray();

    public static ResourceDictionary LoadPalette(AppTheme theme) =>
        new() { Source = new Uri($"Themes/Theme.{theme}.xaml", UriKind.Relative) };

    public static void ApplyTheme(AppTheme theme)
    {
        var merged = System.Windows.Application.Current.Resources.MergedDictionaries;
        var previous = merged
            .Where(d => d.Source?.OriginalString.Contains("Themes/Theme.", StringComparison.OrdinalIgnoreCase) == true)
            .ToList();

        // Add before removing so DynamicResource lookups never miss a key.
        merged.Add(LoadPalette(theme));
        foreach (var dictionary in previous)
        {
            merged.Remove(dictionary);
        }

        CurrentTheme = theme;
        ThemeChanged?.Invoke(theme);
    }

    public static AppTheme LoadSavedTheme()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(SettingsRegPath, writable: false);
            if (Enum.TryParse(key?.GetValue(ThemeValueName) as string, ignoreCase: true, out AppTheme theme) &&
                Enum.IsDefined(theme))
            {
                return theme;
            }
        }
        catch { }
        return DefaultTheme;
    }

    public static void SaveTheme(AppTheme theme)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(SettingsRegPath);
            key.SetValue(ThemeValueName, theme.ToString(), RegistryValueKind.String);
        }
        catch { }
    }

    /// <summary>
    /// Matches the native title bar to the palette; Light keeps the standard Windows caption colour.
    /// </summary>
    public static void ApplyWindowChrome(Window window)
    {
        System.Windows.Media.Color? caption = CurrentTheme != AppTheme.Light && window.TryFindResource("BgPrimary") is SolidColorBrush brush
            ? brush.Color
            : null;
        TaskbarWin32.ApplyCaptionTheme(new WindowInteropHelper(window).Handle, CurrentTheme == AppTheme.Dark, caption);
    }
}
