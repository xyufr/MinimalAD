using MinimalAD.Core.Configuration;

namespace MinimalAD.Core.Optimization;

public sealed record DevFilterDecision(bool ShouldSkip, string? Reason);

/// <summary>
/// Developer-workflow optimization filter designed to eliminate antivirus overhead
/// on Visual Studio, MSBuild, .NET SDK, NuGet, and trusted developer source trees.
/// </summary>
public sealed class DevEnvironmentFilter
{
    public DevFilterDecision Evaluate(string filePath, MinimalAdConfig config, bool isRealTimeScan)
    {
        if (string.IsNullOrWhiteSpace(filePath))
        {
            return new DevFilterDecision(true, "Empty path");
        }

        string normalized;
        try
        {
            normalized = Path.GetFullPath(filePath);
        }
        catch
        {
            normalized = filePath;
        }

        // Never rescan MinimalAD's own quarantine vault or signature/cache files
        var dataRoot = MinimalAdPaths.GetDefaultDataRoot();
        if (IsUnderDirectory(normalized, dataRoot))
        {
            return new DevFilterDecision(true, "MinimalAD internal data directory");
        }

        if (config.DevPolicy == DevOptimizationPolicy.Disabled)
        {
            return new DevFilterDecision(false, null);
        }

        bool isInTrustedDevDir = config.TrustedDevDirectories.Any(dir => IsUnderDirectory(normalized, dir));
        if (!isInTrustedDevDir)
        {
            return new DevFilterDecision(false, null);
        }

        if (config.DevPolicy == DevOptimizationPolicy.SkipAllRealTimeInTrustedDirs && isRealTimeScan)
        {
            return new DevFilterDecision(true, "Trusted developer directory (real-time exclusion)");
        }

        if (config.DevPolicy == DevOptimizationPolicy.SkipBuildArtifacts)
        {
            // Check build intermediate folder segments (bin, obj, .vs, .git, packages, node_modules, etc.)
            var segments = normalized.Split(
                new[] { Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar },
                StringSplitOptions.RemoveEmptyEntries);

            // Exclude filename itself when matching directory segments
            for (int i = 0; i < segments.Length - 1; i++)
            {
                if (config.BuildArtifactFolderNames.Contains(segments[i], StringComparer.OrdinalIgnoreCase))
                {
                    return new DevFilterDecision(true, $"Trusted dev build folder '{segments[i]}'");
                }
            }

            // Check build artifact extensions (.pdb, .obj, .ilk, .tlog, .nupkg, .g.cs, etc.)
            var fileName = Path.GetFileName(normalized);
            foreach (var ext in config.BuildArtifactExtensions)
            {
                if (!string.IsNullOrEmpty(ext) &&
                    fileName.EndsWith(ext, StringComparison.OrdinalIgnoreCase))
                {
                    return new DevFilterDecision(true, $"Trusted dev build artifact '{ext}'");
                }
            }
        }

        return new DevFilterDecision(false, null);
    }

    public static bool IsUnderDirectory(string filePath, string rootDirectory)
    {
        if (string.IsNullOrWhiteSpace(rootDirectory))
        {
            return false;
        }

        string normalizedRoot;
        try
        {
            normalizedRoot = Path.GetFullPath(rootDirectory).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            normalizedRoot = rootDirectory.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }

        if (filePath.Equals(normalizedRoot, StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }

        return filePath.StartsWith(normalizedRoot + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    }
}
