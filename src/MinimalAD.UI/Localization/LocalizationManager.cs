using System.Windows;

namespace MinimalAD.UI.Localization;

public sealed record LanguageOption(string Code, string DisplayName);

public static class LocalizationManager
{
    public const string DefaultLanguage = "en-US";
    public const string English = "en-US";
    public const string Chinese = "zh-CN";
    public const string French = "fr-FR";

    public static readonly IReadOnlyList<LanguageOption> SupportedLanguages = new[]
    {
        new LanguageOption(English, "English"),
        new LanguageOption(French, "Français"),
        new LanguageOption(Chinese, "简体中文")
    };

    private static ResourceDictionary? _activeDictionary;

    public static string CurrentLanguage { get; private set; } = DefaultLanguage;

    public static event Action<string>? LanguageChanged;

    public static string NormalizeLanguage(string? code)
    {
        if (code?.StartsWith("zh", StringComparison.OrdinalIgnoreCase) == true)
        {
            return Chinese;
        }
        if (code?.StartsWith("fr", StringComparison.OrdinalIgnoreCase) == true)
        {
            return French;
        }
        return English;
    }

    public static void ApplyLanguage(string? languageCode)
    {
        string normalized = NormalizeLanguage(languageCode);
        var app = System.Windows.Application.Current;
        if (app is null)
        {
            CurrentLanguage = normalized;
            return;
        }

        var uri = new Uri($"Localization/Strings.{normalized}.xaml", UriKind.Relative);
        var newDict = new ResourceDictionary { Source = uri };

        var merged = app.Resources.MergedDictionaries;
        if (_activeDictionary is not null)
        {
            merged.Remove(_activeDictionary);
        }
        else
        {
            // Remove initial design-time/startup string dictionary from App.xaml if present
            var existing = merged.FirstOrDefault(d =>
                d.Source is not null &&
                d.Source.OriginalString.Contains("Localization/Strings.", StringComparison.OrdinalIgnoreCase));
            if (existing is not null)
            {
                merged.Remove(existing);
            }
        }

        merged.Add(newDict);
        _activeDictionary = newDict;
        CurrentLanguage = normalized;
        LanguageChanged?.Invoke(normalized);
    }

    public static string Get(string key)
    {
        var app = System.Windows.Application.Current;
        if (app is not null && app.TryFindResource(key) is string value)
        {
            return value;
        }
        return key;
    }

    public static string Format(string key, params object[] args)
    {
        string template = Get(key);
        try
        {
            return string.Format(template, args);
        }
        catch
        {
            return template;
        }
    }
}
