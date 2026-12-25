using System.ComponentModel;
using System.Diagnostics;

namespace MinimalAD.Core.DiskUsage;

public sealed record DiskScanProgress(string Path, int Files, int Folders, long Allocated);

/// <summary>
/// Measures a folder or drive with several threads. It only reads. Links are listed but not followed, and a file with
/// several hard links counts once.
/// </summary>
public static class DiskUsageScanner
{
    private const int MaxIssues = 500;
    private const long ProgressInterval = 150;

    /// <summary>A full path without a separator at the end, except for drives.</summary>
    public static string Normalize(string path) => Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));

    /// <summary>Scans until done or cancelled. A cancelled scan returns what it has found so far.</summary>
    /// <param name="progress">Called from other threads, a few times a second.</param>
    public static DiskScanTree Scan(string path, Action<DiskScanProgress>? progress = null, CancellationToken token = default)
    {
        var watch = Stopwatch.StartNew();
        // The deletion rules compare paths, so there must be only one way to write each.
        var run = new Run(Normalize(DirectoryReader.Resolve(Normalize(path))), progress, token);
        // Threads rather than tasks, because they spend most of the time waiting for the disk.
        var threads = Enumerable.Range(0, Math.Clamp(Environment.ProcessorCount, 2, 8))
            .Select(_ => new Thread(run.Work) { IsBackground = true, Name = "Disk usage scan" }).ToList();
        threads.ForEach(t => t.Start());
        threads.ForEach(t => t.Join());
        return run.Finish(watch.Elapsed);
    }

    private sealed class Run
    {
        private readonly object _gate = new();
        private readonly string _root;
        private readonly Action<DiskScanProgress>? _progress;
        private readonly CancellationToken _token;
        private readonly BlockList<DiskNode> _nodes = new();
        private readonly NameStore _names = new();
        private readonly List<string> _extensions = [""];
        private readonly Dictionary<string, ushort> _knownExtensions = new() { [""] = 0 };
        private readonly HashSet<long> _seenFiles = [];
        private readonly Stack<(int Index, string Path)> _pending = new();
        private readonly List<DiskScanIssue> _issues = [];
        private Exception? _error;
        private int _issueCount;
        private int _working;
        private int _files;
        private int _folders = 1;
        private long _allocated;
        private long _lastProgress = Environment.TickCount64;

        public Run(string root, Action<DiskScanProgress>? progress, CancellationToken token)
        {
            _root = root;
            _progress = progress;
            _token = token;
            _nodes.Add(new DiskNode { Name = _names.Add(Path.GetFileName(root) is { Length: > 0 } name ? name : root), Parent = -1, IsFolder = true, Folders = 1 });
            _pending.Push((DiskScanTree.Root, root));
        }

        public void Work()
        {
            var reader = new DirectoryReader();
            var items = new List<DirectoryItem>();
            while (TakeFolder(out var folder))
            {
                try
                {
                    items.Clear();
                    int error = reader.Read(folder.Path, folder.Index == DiskScanTree.Root, items, _token);
                    AddFolder(folder.Index, folder.Path, items, error);
                }
                catch (Exception ex)
                {
                    lock (_gate)
                    {
                        _error ??= ex;
                    }
                }
                finally
                {
                    lock (_gate)
                    {
                        _working--;
                        Monitor.PulseAll(_gate);
                    }
                }
            }
        }

        public DiskScanTree Finish(TimeSpan duration) => _error is not null
            ? throw new InvalidOperationException("The scan failed.", _error)
            : new DiskScanTree(_root, _nodes, _names, _extensions)
            {
                Issues = _issues,
                IssueCount = _issueCount,
                WasCancelled = _token.IsCancellationRequested,
                Duration = duration
            };

        private bool TakeFolder(out (int Index, string Path) folder)
        {
            lock (_gate)
            {
                // A folder that another thread is reading can still bring more work.
                while (_pending.Count == 0 && _working > 0)
                {
                    Monitor.Wait(_gate);
                }
                if (_token.IsCancellationRequested || _error is not null || !_pending.TryPop(out folder))
                {
                    folder = default;
                    // Lets the other threads stop too.
                    _pending.Clear();
                    return false;
                }
                _working++;
                return true;
            }
        }

        private void AddFolder(int index, string path, List<DirectoryItem> items, int error)
        {
            var extensions = items.ConvertAll(i => i.IsFolder ? "" : DiskScanTree.ExtensionFrom(i.Name));
            DiskScanProgress? report = null;
            lock (_gate)
            {
                // Files that disappear during the scan are normal.
                if (error != 0 && (index == DiskScanTree.Root || error is not (DirectoryReader.FileNotFound or DirectoryReader.PathNotFound)))
                {
                    _issueCount++;
                    if (_issues.Count < MaxIssues)
                    {
                        _issues.Add(new DiskScanIssue(path, new Win32Exception(error).Message));
                    }
                }

                int first = _nodes.Count;
                for (int i = 0; i < items.Count; i++)
                {
                    var item = items[i];
                    bool counted = item.IsFolder || item.FileId is 0 or -1 || _seenFiles.Add(item.FileId);
                    long allocated = counted ? item.Allocated : 0;
                    _nodes.Add(new DiskNode
                    {
                        Name = _names.Add(item.Name),
                        Parent = index,
                        Files = item.IsFolder ? 0 : 1,
                        Folders = item.IsFolder ? 1 : 0,
                        Size = counted ? item.Size : 0,
                        Allocated = allocated,
                        Modified = item.Modified,
                        Extension = DiskScanTree.AddExtension(extensions[i], _extensions, _knownExtensions),
                        IsFolder = item.IsFolder,
                        IsLink = item.IsLink
                    });
                    _allocated += allocated;
                    if (!item.IsFolder)
                    {
                        _files++;
                        continue;
                    }
                    _folders++;
                    if (!item.IsLink)
                    {
                        _pending.Push((first + i, Path.Join(path, item.Name)));
                    }
                }
                ref var node = ref _nodes[index];
                node.FirstChild = first;
                node.ChildCount = items.Count;

                if (_progress is not null && Environment.TickCount64 - _lastProgress >= ProgressInterval)
                {
                    _lastProgress = Environment.TickCount64;
                    report = new DiskScanProgress(path, _files, _folders, _allocated);
                }
            }
            if (report is not null)
            {
                _progress!(report);
            }
        }
    }
}
