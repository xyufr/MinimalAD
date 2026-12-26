using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Windows;
using Microsoft.Win32;
using MinimalAD.Core.Update;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI;

/// <summary>The version in the sidebar and the update button in the header.</summary>
public partial class MainWindow
{
    private const string AutoCheckValueName = "AutoUpdateCheck";
    private const int ErrorCancelled = 1223;
    private static readonly string UpdateFolder = Path.Combine(Path.GetTempPath(), "MinimalAD-Update");

    private AppRelease? _newRelease;
    private (string Key, object[] Args) _updateText = ("UpdateCheck", Array.Empty<object>());

    /// <summary>Raised once the installer of the new version is running and waits for this program to exit.</summary>
    public event Action? UpdateStarted;

    private static Version CurrentVersion => typeof(MainWindow).Assembly.GetName().Version ?? new Version(0, 0, 0);

    private void InitializeUpdate()
    {
        VersionText.Text = $"v{CurrentVersion.ToString(3)}";
        LocalizationManager.LanguageChanged += _ => ShowUpdateText(_updateText.Key, _updateText.Args);
        ShowUpdateText("UpdateCheck");
        AutoUpdateCheck.IsChecked = LoadAutoCheck();
    }

    private void OnAutoUpdateClick(object sender, RoutedEventArgs e)
    {
        bool enabled = AutoUpdateCheck.IsChecked == true;
        SaveAutoCheck(enabled);
        if (enabled)
        {
            // Otherwise the next check could be a day away.
            _ = CheckForUpdateInBackgroundAsync();
        }
    }

    // Stored per user next to the theme, for the reason given in ThemeManager. On unless turned off.
    private static bool LoadAutoCheck()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
            return key?.GetValue(AutoCheckValueName) is not 0;
        }
        catch
        {
            return true;
        }
    }

    private static void SaveAutoCheck(bool enabled)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            key.SetValue(AutoCheckValueName, enabled ? 1 : 0, RegistryValueKind.DWord);
        }
        catch { }
    }

    private void ShowUpdateText(string key, params object[] args)
    {
        _updateText = (key, args);
        UpdateText.Text = LocalizationManager.Format(key, args);
    }

    /// <summary>Quiet check in the background. Returns the new version the first time it is seen.</summary>
    public async Task<string?> CheckForUpdateInBackgroundAsync()
    {
        if (!UpdateLink.IsEnabled)
        {
            return null;
        }
        var known = _newRelease?.Version;
        try
        {
            // Left behind by the previous update.
            if (Directory.Exists(UpdateFolder))
            {
                Directory.Delete(UpdateFolder, recursive: true);
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
        }
        if (AutoUpdateCheck.IsChecked != true)
        {
            return null;
        }
        try
        {
            await FindReleaseAsync();
        }
        catch (Exception ex) when (IsExpected(ex))
        {
            // Offline, for example. The user can still check by hand.
            return null;
        }
        return _newRelease is { } release && release.Version != known ? release.Version.ToString() : null;
    }

    private async void OnUpdateClick(object sender, RoutedEventArgs e)
    {
        UpdateLink.IsEnabled = false;
        try
        {
            if (_newRelease is null)
            {
                ShowUpdateText("UpdateChecking");
                await FindReleaseAsync();
                if (_newRelease is null)
                {
                    ShowUpdateText("UpdateLatest");
                }
            }
            else
            {
                await InstallReleaseAsync(_newRelease);
            }
        }
        catch (Exception ex) when (IsExpected(ex))
        {
            ShowIdleText();
            System.Windows.MessageBox.Show(this, LocalizationManager.Format("UpdateFailedFmt", ex.Message),
                "MinimalAD", MessageBoxButton.OK, MessageBoxImage.Warning);
        }
        finally
        {
            UpdateLink.IsEnabled = true;
        }
    }

    private async Task FindReleaseAsync()
    {
        _newRelease = await AppUpdater.CheckAsync(CurrentVersion) ?? _newRelease;
        if (_newRelease is not null)
        {
            ShowIdleText();
        }
    }

    private void ShowIdleText()
    {
        if (_newRelease is { } release)
        {
            ShowUpdateText("UpdateInstallFmt", release.Version);
            UpdateLink.FontWeight = FontWeights.SemiBold;
        }
        else
        {
            ShowUpdateText("UpdateCheck");
        }
    }

    private async Task InstallReleaseAsync(AppRelease release)
    {
        if (System.Windows.MessageBox.Show(this, LocalizationManager.Format("UpdateConfirmFmt", release.Version),
                "MinimalAD", MessageBoxButton.OKCancel, MessageBoxImage.Question) != MessageBoxResult.OK)
        {
            return;
        }

        Directory.CreateDirectory(UpdateFolder);
        string path = Path.Combine(UpdateFolder, $"MinimalAD-{release.Version}.exe");
        ShowUpdateText("UpdateDownloadingFmt", 0);
        var progress = new Progress<int>(percent =>
        {
            // Late reports must not replace the next step's text.
            if (_updateText.Key == "UpdateDownloadingFmt")
            {
                ShowUpdateText("UpdateDownloadingFmt", percent);
            }
        });
        await using var locked = await AppUpdater.DownloadAsync(release, path, progress);

        ShowUpdateText("UpdateApproving");
        try
        {
            // Off the UI thread: this returns only after the administrator prompt is answered.
            await Task.Run(() => Process.Start(new ProcessStartInfo(path, $"--update --wait-pid {Environment.ProcessId}")
            {
                UseShellExecute = true,
                Verb = "runas"
            })?.Dispose());
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == ErrorCancelled)
        {
            ShowIdleText();
            return;
        }
        UpdateStarted?.Invoke();
    }

    private static bool IsExpected(Exception ex) =>
        ex is HttpRequestException or OperationCanceledException or IOException or InvalidDataException
            or UnauthorizedAccessException or Win32Exception;
}
