namespace MinimalAD.Core.DiskUsage;

/// <summary>A file or folder. The numbers of a folder include everything in it, and the folder itself.</summary>
public struct DiskNode
{
    /// <summary>Read it with <see cref="DiskScanTree.NameOf"/>.</summary>
    internal NameRef Name;
    /// <summary>-1 for the root. Always lower than the node's own index.</summary>
    public int Parent;
    /// <summary>The children are stored next to each other.</summary>
    public int FirstChild;
    public int ChildCount;
    public int Files;
    public int Folders;
    public long Size;
    /// <summary>The space taken on the disk.</summary>
    public long Allocated;
    /// <summary>A UTC file time.</summary>
    public long Modified;
    public ushort Extension;
    public bool IsFolder;
    public bool IsLink;
    public bool IsDeleted;

    public readonly int Items => Files + Folders;
}

public sealed record DiskScanIssue(string Path, string Reason);

/// <param name="Extension">With the dot and in lower case, or empty.</param>
public sealed record DiskFileType(string Extension, long Size, long Allocated, int Files, double Percent);

public enum DiskSort
{
    Name,
    Size,
    Allocated,
    Items,
    Files,
    Folders
}

/// <summary>
/// The result of a scan, kept in memory. Changes must come from one thread, which can also read freely. Other threads can
/// call <see cref="FileTypes"/>, <see cref="LargestFiles"/> and <see cref="Search"/> at any time.
/// </summary>
public sealed class DiskScanTree
{
    public const int Root = 0;

    private readonly object _gate = new();
    private readonly BlockList<DiskNode> _nodes;
    private readonly NameStore _names;
    /// <summary>The first entry is for files without an extension, and for folders.</summary>
    private readonly List<string> _extensions;

    internal DiskScanTree(string rootPath, BlockList<DiskNode> nodes, NameStore names, List<string> extensions)
    {
        RootPath = rootPath;
        _nodes = nodes;
        _names = names;
        _extensions = extensions;
        // Children come after their folder, so going backwards completes every folder before it is added to its parent.
        for (int i = nodes.Count - 1; i > 0; i--)
        {
            Add(ref nodes[nodes[i].Parent], nodes[i], 1);
        }
    }

    public string RootPath { get; }

    /// <summary>The first few hundred problems. <see cref="IssueCount"/> has the total.</summary>
    public IReadOnlyList<DiskScanIssue> Issues { get; internal init; } = [];

    public int IssueCount { get; internal init; }

    public bool WasCancelled { get; internal init; }

    public TimeSpan Duration { get; internal init; }

    public DiskNode this[int index] => _nodes[index];

    public bool Exists(int index) => index >= 0 && index < _nodes.Count && !_nodes[index].IsDeleted;

    public string NameOf(int index) => _names.Get(_nodes[index].Name);

    public string ExtensionOf(int index) => _extensions[_nodes[index].Extension];

    /// <summary>The folder itself, or the folder that contains the file.</summary>
    public int FolderOf(int index) => _nodes[index].IsFolder ? index : _nodes[index].Parent;

    public string PathOf(int index) => index == Root ? RootPath : System.IO.Path.Join(RootPath, PathOf(index, Root));

    /// <summary>The path below one of the folders that contain the node.</summary>
    public string PathOf(int index, int folder)
    {
        var parts = new Stack<string>();
        for (int i = index; i > Root && i != folder; i = _nodes[i].Parent)
        {
            parts.Push(NameOf(i));
        }
        return string.Join('\\', parts);
    }

    /// <summary>The share of the parent folder's space, from 0 to 100.</summary>
    public double PercentOfParent(int index) =>
        index == Root ? 100 : Percent(_nodes[index].Allocated, _nodes[_nodes[index].Parent].Allocated);

    public double PercentOf(int index, int folder) => Percent(_nodes[index].Allocated, _nodes[folder].Allocated);

    public bool HasChildren(int index)
    {
        var node = _nodes[index];
        for (int i = 0; i < node.ChildCount; i++)
        {
            if (!_nodes[node.FirstChild + i].IsDeleted)
            {
                return true;
            }
        }
        return false;
    }

    public List<int> Children(int index, DiskSort sort, bool ascending)
    {
        var node = _nodes[index];
        var children = Enumerable.Range(node.FirstChild, node.ChildCount).Where(i => !_nodes[i].IsDeleted).ToList();
        var names = new string[node.ChildCount];
        foreach (int i in children)
        {
            names[i - node.FirstChild] = NameOf(i);
        }
        int direction = ascending ? 1 : -1;
        children.Sort((a, b) =>
        {
            ref var x = ref _nodes[a];
            ref var y = ref _nodes[b];
            string nameX = names[a - node.FirstChild], nameY = names[b - node.FirstChild];
            int order = sort switch
            {
                DiskSort.Size => x.Size.CompareTo(y.Size),
                DiskSort.Allocated => x.Allocated.CompareTo(y.Allocated),
                DiskSort.Items => x.Items.CompareTo(y.Items),
                DiskSort.Files => x.Files.CompareTo(y.Files),
                DiskSort.Folders => x.Folders.CompareTo(y.Folders),
                _ => string.Compare(nameX, nameY, StringComparison.CurrentCultureIgnoreCase)
            };
            return order != 0 ? order * direction : string.Compare(nameX, nameY, StringComparison.CurrentCultureIgnoreCase);
        });
        return children;
    }

    /// <summary>The extensions in a folder and everything below it, those that take the most space first.</summary>
    public List<DiskFileType> FileTypes(int folder)
    {
        lock (_gate)
        {
            var totals = new (long Size, long Allocated, int Files)[_extensions.Count];
            var pending = new Stack<int>([folder]);
            while (pending.TryPop(out int index))
            {
                var node = _nodes[index];
                if (node.IsDeleted)
                {
                    continue;
                }
                if (!node.IsFolder)
                {
                    ref var total = ref totals[node.Extension];
                    total.Size += node.Size;
                    total.Allocated += node.Allocated;
                    total.Files++;
                }
                for (int i = 0; i < node.ChildCount; i++)
                {
                    pending.Push(node.FirstChild + i);
                }
            }
            long all = _nodes[folder].Allocated;
            return totals.Select((t, i) => new DiskFileType(_extensions[i], t.Size, t.Allocated, t.Files, Percent(t.Allocated, all)))
                .Where(t => t.Files > 0)
                .OrderByDescending(t => t.Allocated).ThenByDescending(t => t.Files).ThenBy(t => t.Extension, StringComparer.Ordinal)
                .ToList();
        }
    }

    /// <summary>The files that take the most space in a folder and everything below it, largest first.</summary>
    /// <param name="extension">Null for all, or empty for files without an extension.</param>
    /// <param name="search">Part of the file name, or empty.</param>
    public List<int> LargestFiles(int folder, string? extension = null, string search = "", int limit = 250)
    {
        lock (_gate)
        {
            int wanted = extension is null ? -1 : _extensions.IndexOf(extension);
            if (extension is not null && wanted < 0)
            {
                return [];
            }
            // The smallest file comes out first, to make room for a larger one.
            var largest = new PriorityQueue<int, long>();
            Span<char> buffer = stackalloc char[256];
            var pending = new Stack<int>([folder]);
            while (pending.TryPop(out int index))
            {
                var node = _nodes[index];
                if (node.IsDeleted ||
                    largest.Count == limit && largest.TryPeek(out _, out long smallest) && node.Allocated <= smallest)
                {
                    continue;
                }
                for (int i = 0; i < node.ChildCount; i++)
                {
                    pending.Push(node.FirstChild + i);
                }
                if (node.IsFolder || wanted >= 0 && node.Extension != wanted ||
                    search.Length > 0 && !_names.Get(node.Name, buffer).Contains(search, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                if (largest.Count < limit)
                {
                    largest.Enqueue(index, node.Allocated);
                }
                else
                {
                    largest.EnqueueDequeue(index, node.Allocated);
                }
            }
            return largest.UnorderedItems.Select(i => i.Element)
                .OrderByDescending(i => _nodes[i].Allocated).ThenBy(NameOf, StringComparer.CurrentCultureIgnoreCase)
                .ToList();
        }
    }

    /// <summary>
    /// Which nodes to show for a search: those with the text in their name, the folders that lead to them, and everything
    /// in folders that match. The result has one value for each node.
    /// </summary>
    public bool[] Search(string text)
    {
        lock (_gate)
        {
            var show = new bool[_nodes.Count];
            Span<char> buffer = stackalloc char[256];
            for (int i = 1; i < show.Length; i++)
            {
                var node = _nodes[i];
                show[i] = !node.IsDeleted && (show[node.Parent] || _names.Get(node.Name, buffer).Contains(text, StringComparison.OrdinalIgnoreCase));
            }
            for (int i = show.Length - 1; i > 0; i--)
            {
                show[_nodes[i].Parent] |= show[i];
            }
            return show;
        }
    }

    /// <summary>Takes a deleted file or folder out of the tree and out of all totals.</summary>
    public void Remove(int index)
    {
        if (index == Root || !Exists(index))
        {
            return;
        }
        lock (_gate)
        {
            AddToParents(index, _nodes[index], -1);
            MarkDeleted(index);
        }
    }

    /// <summary>Puts the result of a new scan in the place of a folder.</summary>
    public void Replace(int index, DiskScanTree scan)
    {
        if (!Exists(index))
        {
            return;
        }
        lock (_gate)
        {
            var known = new Dictionary<string, ushort>();
            for (int i = 0; i < _extensions.Count; i++)
            {
                known[_extensions[i]] = (ushort)i;
            }
            var extensions = scan._extensions.Select(e => AddExtension(e, _extensions, known)).ToArray();

            // The new root is this folder, so the first new node is the one after it.
            int offset = _nodes.Count - 1;
            Span<char> buffer = stackalloc char[256];
            for (int i = 1; i < scan._nodes.Count; i++)
            {
                var node = scan._nodes[i];
                node.Name = _names.Add(scan._names.Get(node.Name, buffer));
                node.Parent = node.Parent == Root ? index : node.Parent + offset;
                node.FirstChild += offset;
                node.Extension = extensions[node.Extension];
                _nodes.Add(node);
            }

            var root = scan._nodes[Root];
            ref var target = ref _nodes[index];
            AddToParents(index, target, -1);
            for (int i = 0; i < target.ChildCount; i++)
            {
                MarkDeleted(target.FirstChild + i);
            }
            target.FirstChild = root.FirstChild + offset;
            target.ChildCount = root.ChildCount;
            target.Files = root.Files;
            target.Folders = root.Folders;
            target.Size = root.Size;
            target.Allocated = root.Allocated;
            AddToParents(index, target, 1);
        }
    }

    /// <summary>The extension with the dot and in lower case. Empty for names such as ".gitignore", and for endings that are none.</summary>
    public static string ExtensionFrom(string name)
    {
        int dot = name.LastIndexOf('.');
        var ending = name.AsSpan(dot + 1);
        return dot <= 0 || ending.Length is 0 or > 16 || ending.IndexOfAny(" \t") >= 0 ? "" : name[dot..].ToLowerInvariant();
    }

    internal static ushort AddExtension(string extension, List<string> extensions, Dictionary<string, ushort> known)
    {
        if (!known.TryGetValue(extension, out ushort index) && extensions.Count < ushort.MaxValue)
        {
            index = (ushort)extensions.Count;
            extensions.Add(extension);
            known[extension] = index;
        }
        return index;
    }

    private static double Percent(long part, long whole) => whole > 0 ? Math.Clamp(100.0 * part / whole, 0, 100) : 0;

    private static void Add(ref DiskNode folder, in DiskNode node, int sign)
    {
        folder.Files += sign * node.Files;
        folder.Folders += sign * node.Folders;
        folder.Size += sign * node.Size;
        folder.Allocated += sign * node.Allocated;
    }

    private void AddToParents(int index, in DiskNode node, int sign)
    {
        for (int i = _nodes[index].Parent; i >= 0; i = _nodes[i].Parent)
        {
            Add(ref _nodes[i], node, sign);
        }
    }

    private void MarkDeleted(int index)
    {
        var pending = new Stack<int>([index]);
        while (pending.TryPop(out int i))
        {
            _nodes[i].IsDeleted = true;
            for (int child = 0; child < _nodes[i].ChildCount; child++)
            {
                pending.Push(_nodes[i].FirstChild + child);
            }
        }
    }
}
