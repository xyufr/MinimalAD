using Microsoft.Win32;
using MinimalAD.Core.Configuration;

namespace MinimalAD.UI.Performance;

/// <summary>
/// Detects the Windows 11 Light/Dark taskbar theme (SystemUsesLightTheme) and notifies listeners
/// on live changes. Application surfaces are themed by <see cref="Themes.ThemeManager"/> instead.
/// </summary>
public sealed class ThemeDetector : IDisposable
{
    private const string PersonalizeRegPath = @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

    private bool _systemUsesLightTheme;
    private bool _disposed;

    public ThemeDetector()
    {
        RefreshFromRegistry();
        SystemEvents.UserPreferenceChanged += OnUserPreferenceChanged;
    }

    public bool SystemUsesLightTheme => _systemUsesLightTheme;

    public event Action? ThemeChanged;

    public bool ResolveIsLightTheme(PerfThemeMode mode)
    {
        return mode switch
        {
            PerfThemeMode.Light => true,
            PerfThemeMode.Dark => false,
            _ => _systemUsesLightTheme
        };
    }

    public void RefreshFromRegistry()
    {
        bool prevSys = _systemUsesLightTheme;

        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(PersonalizeRegPath, writable: false);
            if (key is not null)
            {
                _systemUsesLightTheme = key.GetValue("SystemUsesLightTheme") is int s && s != 0;
            }
        }
        catch { }

        if (prevSys != _systemUsesLightTheme)
        {
            ThemeChanged?.Invoke();
        }
    }

    private void OnUserPreferenceChanged(object? sender, UserPreferenceChangedEventArgs e)
    {
        if (e.Category is UserPreferenceCategory.General or UserPreferenceCategory.Color or UserPreferenceCategory.VisualStyle)
        {
            RefreshFromRegistry();
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        SystemEvents.UserPreferenceChanged -= OnUserPreferenceChanged;
    }
}
