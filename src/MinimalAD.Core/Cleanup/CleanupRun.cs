using System.IO.Enumeration;

namespace MinimalAD.Core.Cleanup;

/// <summary>Goes through the folders of one category and counts or deletes their files.</summary>
public sealed class CleanupRun(CleanupCategory category, bool delete, DateTime utcNow, Action<CleanupResult>? progress, CancellationToken token)
{
    // Programs in low integrity use this folder in Temp and cannot create it again with the right permissions.
    private const string KeptFolder = "Low";

    private readonly record struct Entry(string Path, string Name, bool IsFolder, bool IsLink, long Length, DateTime Changed);

    private CleanupResult _result = new(category);
    private long _lastProgress = Environment.TickCount64;

    public CleanupResult Execute(IEnumerable<CleanupRoot> roots)
    {
        try
        {
            foreach (var root in roots)
            {
                Visit(root);
            }
        }
        catch (OperationCanceledException)
        {
            _result = _result with { Status = CleanupStatus.Cancelled };
        }
        return _result;
    }

    private void Visit(CleanupRoot root)
    {
        switch (CleanupFile.CheckFolder(root.Path))
        {
            case CleanupFileOutcome.Missing:
                return;
            case CleanupFileOutcome.Link:
                _result = _result with { Links = _result.Links + 1 };
                return;
            case CleanupFileOutcome.Denied:
                _result = _result with { Denied = _result.Denied + 1 };
                return;
        }

        DateTime cutoff = utcNow - root.MinimumAge;
        if (List(root.Path) is not { } entries)
        {
            return;
        }
        foreach (var entry in entries)
        {
            Check();
            if (entry.IsFolder)
            {
                if (!root.Subfolders || entry.Name.Equals(KeptFolder, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                if (entry.IsLink)
                {
                    _result = _result with { Links = _result.Links + 1 };
                    continue;
                }
                VisitFolder(root, entry, cutoff);
            }
            else if (FileSystemName.MatchesSimpleExpression(root.Pattern, entry.Name))
            {
                if (entry.IsLink)
                {
                    _result = _result with { Links = _result.Links + 1 };
                    continue;
                }
                Take(entry, cutoff);
            }
        }
    }

    private void VisitFolder(CleanupRoot root, Entry top, DateTime cutoff)
    {
        var files = new List<Entry>();
        var folders = new List<Entry>();
        bool recent = false;
        long deniedBefore = _result.Denied;
        var pending = new Stack<Entry>();
        pending.Push(top);
        while (pending.TryPop(out var folder))
        {
            folders.Add(folder);
            recent |= folder.Changed > cutoff;
            foreach (var entry in List(folder.Path) ?? [])
            {
                Check();
                if (entry.IsLink)
                {
                    _result = _result with { Links = _result.Links + 1 };
                }
                else if (entry.IsFolder)
                {
                    pending.Push(entry);
                }
                else if (root.KeepTogether || FileSystemName.MatchesSimpleExpression(root.Pattern, entry.Name))
                {
                    files.Add(entry);
                    recent |= entry.Changed > cutoff;
                }
            }
        }

        if (!root.KeepTogether)
        {
            files.ForEach(f => Take(f, cutoff));
            return;
        }
        // An empty folder frees nothing, and a program may be waiting to use it.
        if (files.Count == 0)
        {
            return;
        }
        if (recent)
        {
            _result = _result with { Recent = _result.Recent + files.Count };
            return;
        }
        if (_result.Denied > deniedBefore)
        {
            // What we cannot see may be recent.
            _result = _result with { Denied = _result.Denied + files.Count };
            return;
        }
        if (delete)
        {
            foreach (var file in files)
            {
                Check();
                var outcome = CleanupFile.Delete(file.Path, cutoff, commit: false, out _);
                if (outcome is CleanupFileOutcome.InUse or CleanupFileOutcome.Recent)
                {
                    _result = outcome == CleanupFileOutcome.InUse
                        ? _result with { InUse = _result.InUse + files.Count }
                        : _result with { Recent = _result.Recent + files.Count };
                    return;
                }
            }
        }
        files.ForEach(f => Take(f, cutoff));
        if (delete)
        {
            // Parents were added before their subfolders.
            for (int i = folders.Count - 1; i >= 0; i--)
            {
                CleanupFile.DeleteEmptyFolder(folders[i].Path);
            }
        }
    }

    private void Take(Entry file, DateTime cutoff)
    {
        Check();
        long bytes = file.Length;
        var outcome = file.Changed > cutoff ? CleanupFileOutcome.Recent
            : delete ? CleanupFile.Delete(file.Path, cutoff, commit: true, out bytes)
            : CleanupFileOutcome.Done;
        _result = outcome switch
        {
            CleanupFileOutcome.Done => _result with { Files = _result.Files + 1, Bytes = _result.Bytes + bytes },
            CleanupFileOutcome.Recent => _result with { Recent = _result.Recent + 1 },
            CleanupFileOutcome.InUse => _result with { InUse = _result.InUse + 1 },
            CleanupFileOutcome.Link => _result with { Links = _result.Links + 1 },
            CleanupFileOutcome.Denied => _result with { Denied = _result.Denied + 1 },
            _ => _result
        };
    }

    /// <summary>The entries of a folder, or null after counting it when it cannot be read.</summary>
    private List<Entry>? List(string folder)
    {
        try
        {
            return new FileSystemEnumerable<Entry>(
                CleanupFile.LongPathPrefix + folder,
                (ref FileSystemEntry e) =>
                {
                    string name = e.FileName.ToString();
                    var created = e.CreationTimeUtc.UtcDateTime;
                    var written = e.LastWriteTimeUtc.UtcDateTime;
                    return new Entry($@"{folder}\{name}", name, e.IsDirectory, (e.Attributes & FileAttributes.ReparsePoint) != 0,
                        e.IsDirectory ? 0 : e.Length, created > written ? created : written);
                },
                new EnumerationOptions { AttributesToSkip = 0, IgnoreInaccessible = false }).ToList();
        }
        catch (DirectoryNotFoundException)
        {
            return null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            _result = _result with { Denied = _result.Denied + 1 };
            return null;
        }
    }

    private void Check()
    {
        token.ThrowIfCancellationRequested();
        if (progress is not null && Environment.TickCount64 - _lastProgress >= 200)
        {
            _lastProgress = Environment.TickCount64;
            progress(_result);
        }
    }
}
