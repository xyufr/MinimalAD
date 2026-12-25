namespace MinimalAD.Core.DiskUsage;

/// <summary>A local drive with its capacity.</summary>
public sealed record DiskVolume(string Path, string Label, long Total, long Free, bool IsRemovable)
{
    public long Used => Math.Max(0, Total - Free);

    public double UsedPercent => Total > 0 ? 100.0 * Used / Total : 0;

    /// <summary>All local drives that are ready. This can take a moment when a drive has to wake up.</summary>
    public static IReadOnlyList<DiskVolume> ReadAll()
    {
        var volumes = new List<DiskVolume>();
        foreach (var drive in DriveInfo.GetDrives().Where(d => d.DriveType is DriveType.Fixed or DriveType.Removable))
        {
            try
            {
                if (drive.IsReady && drive.TotalSize > 0)
                {
                    volumes.Add(new DiskVolume(drive.Name, drive.VolumeLabel, drive.TotalSize, drive.TotalFreeSpace, drive.DriveType == DriveType.Removable));
                }
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                // Removed or locked in the meantime.
            }
        }
        return volumes;
    }
}
