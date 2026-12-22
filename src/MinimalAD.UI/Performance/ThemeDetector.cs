using Microsoft.Win32;
using MinimalAD.Core.Configuration;

namespace MinimalAD.UI.Performance;

/// <summary>
/// Detects Windows 11 Light/Dark theme for both taskbar (SystemUsesLightTheme)
/// and application surfaces (AppsUseLightTheme), and notifies listeners on live changes.
/// </summary>
public sealed class ThemeDetector : IDisposable
{
    private const string PersonalizeRegPath = @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

    private bool _systemUsesLightTheme;
    private bool _appsUseLightTheme;
    private bool _disposed;

    public ThemeDetector()
    {
        RefreshFromRegistry();
        SystemEvents.UserPreferenceChanged += OnUserPreferenceChanged;
    }

    public bool SystemUsesLightTheme => _systemUsesLightTheme;
    public bool AppsUseLightTheme => _appsUseLightTheme;

    public event Action? ThemeChanged;

    public bool ResolveIsLightTheme(PerfThemeMode mode, bool forTaskbar)
    {
        return mode switch
        {
            PerfThemeMode.Light => true,
            PerfThemeMode.Dark => false,
            _ => forTaskbar ? _systemUsesLightTheme : _appsUseLightTheme
        };
    }

    public void RefreshFromRegistry()
    {
        bool prevSys = _systemUsesLightTheme;
        bool prevApp = _appsUseLightTheme;

        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(PersonalizeRegPath, writable: false);
            if (key is not null)
            {
                _systemUsesLightTheme = key.GetValue("SystemUsesLightTheme") is int s && s != 0;
                _appsUseLightTheme = key.GetValue("AppsUseLightTheme") is int a && a != 0;
            }
        }
        catch { }

        if (prevSys != _systemUsesLightTheme || prevApp != _appsUseLightTheme)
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
