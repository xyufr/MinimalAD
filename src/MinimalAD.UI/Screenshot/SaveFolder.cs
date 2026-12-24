using System.IO;
using Microsoft.Win32;
using MinimalAD.UI.Themes;

namespace MinimalAD.UI.Screenshot;

/// <summary>Where screenshots or recordings are saved: the desktop unless the user chose another folder.</summary>
internal sealed class SaveFolder
{
    public static readonly SaveFolder Screenshots = new("ScreenshotFolder");
    public static readonly SaveFolder Recordings = new("RecordingFolder");

    private readonly string _registryValueName;

    private SaveFolder(string registryValueName) => _registryValueName = registryValueName;

    public static string Desktop => Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);

    /// <summary>The chosen folder, even if it does not exist at the moment.</summary>
    public string Chosen
    {
        get
        {
            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(ThemeManager.SettingsRegPath, writable: false);
                if (key?.GetValue(_registryValueName) is string { Length: > 0 } folder)
                {
                    return folder;
                }
            }
            catch { }
            return Desktop;
        }
    }

    /// <summary>The folder to use now. The desktop replaces a missing one, for example on a removed USB drive.</summary>
    public string Current => Chosen is var folder && Directory.Exists(folder) ? folder : Desktop;

    public void Save(string folder)
    {
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ThemeManager.SettingsRegPath);
            if (string.Equals(folder, Desktop, StringComparison.OrdinalIgnoreCase))
            {
                // Not stored, so that it follows when the user moves the desktop.
                key.DeleteValue(_registryValueName, throwOnMissingValue: false);
            }
            else
            {
                key.SetValue(_registryValueName, folder, RegistryValueKind.String);
            }
        }
        catch { }
    }

    /// <summary>Tries it, because permissions alone do not tell whether files can be created.</summary>
    public static bool IsWritable(string folder)
    {
        try
        {
            using var _ = new FileStream(Path.Combine(folder, $"MinimalAD_{Guid.NewGuid():N}.tmp"), FileMode.CreateNew,
                FileAccess.Write, FileShare.None, 1, FileOptions.DeleteOnClose);
            return true;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return false;
        }
    }
}
