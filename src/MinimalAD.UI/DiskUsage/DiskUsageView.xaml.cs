using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using MinimalAD.Core.DiskUsage;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;
using Brush = System.Windows.Media.Brush;
using KeyEventArgs = System.Windows.Input.KeyEventArgs;

namespace MinimalAD.UI.DiskUsage;

/// <summary>The disk usage tab. Scanning only reads; files are deleted after the user confirms.</summary>
public partial class DiskUsageView : System.Windows.Controls.UserControl
{
    /// <summary>Folders with more entries show the rest only on request.</summary>
    private const int MaxChildren = 1000;
    private const int MaxDepthIndent = 12;
    private const int MaxSiblings = 30;
    private const int MaxConfirmLines = 8;
    /// <summary>How long a scan is kept while the window is hidden, for example during a screen recording. It can take over 100 MB.</summary>
    private static readonly TimeSpan KeepHidden = TimeSpan.FromMinutes(5);

    private static readonly Brush[] Palette = new[]
    {
        "#4BA3E3", "#E87A3E", "#9B6DF0", "#3FB96B", "#E55353", "#2BB5B5", "#C4B429", "#5C85F5",
        "#DF62B0", "#49C28E", "#E09A2B", "#7B8CF7", "#E86985", "#35A8D6", "#9EBF3B", "#B374E8"
    }.Select(CreateBrush).ToArray();
    private static readonly Brush FolderBrush = CreateBrush("#E0A73A");
    private static readonly Brush NearlyFullBrush = CreateBrush("#E09A2B");
    private static readonly Brush FullBrush = CreateBrush("#E55353");

    private readonly DispatcherTimer _searchTimer = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private readonly DispatcherTimer _releaseTimer = new() { Interval = KeepHidden };
    private readonly HashSet<int> _expanded = [];
    private readonly HashSet<int> _showAll = [];
    private readonly HashSet<int> _queue = [];
    private IReadOnlyList<DiskVolume> _volumes = [];
    private DiskScanTree? _tree;
    private string _target = DiskUsageScanner.Normalize(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile));
    /// <summary>Not null while scanning.</summary>
    private CancellationTokenSource? _scan;
    private bool _deleting;
    private bool _updating;
    private int _selected;
    /// <summary>The folder that the large files and the file types belong to.</summary>
    private int _scope;
    /// <summary>The large file whose details are open.</summary>
    private int? _detail;
    private bool _largeMode;
    private string? _extension;
    private bool[]? _searchShow;
    private DiskSort _sort = DiskSort.Allocated;
    private bool _ascending;
    private int _listVersion;
    /// <summary>Whether the result was dropped, even if a scan or deletion is still ending.</summary>
    private bool _released;

    public DiskUsageView()
    {
        InitializeComponent();
        _searchTimer.Tick += async (_, _) =>
        {
            _searchTimer.Stop();
            await SearchAsync();
        };
        _releaseTimer.Tick += (_, _) => Release();
        IsVisibleChanged += (_, _) => WatchWindow();
        ColTreeAllocated.SortDirection = ListSortDirection.Descending;
        ShowAll();
    }

    /// <summary>Something for the status line of the window.</summary>
    public event Action<string>? StatusChanged;

    private bool IsBusy => _scan is not null || _deleting;

    private static string Text(string key) => LocalizationManager.Get(key);

    private static string Text(string key, params object[] args) => LocalizationManager.Format(key, args);

    private static string FormatSize(long bytes) => MainWindow.FormatSize(bytes);

    private static Brush CreateBrush(string color)
    {
        var brush = new SolidColorBrush((System.Windows.Media.Color)System.Windows.Media.ColorConverter.ConvertFromString(color));
        brush.Freeze();
        return brush;
    }

    /// <summary>Always the same color for the same extension.</summary>
    private static Brush BrushFor(string extension)
    {
        uint hash = 2166136261;
        foreach (char c in extension)
        {
            hash = (hash ^ c) * 16777619;
        }
        return Palette[hash % Palette.Length];
    }

    // ---- Scanning ----

    /// <summary>Shows the drives when the tab is opened. A scan starts only when the user asks for it.</summary>
    public async Task OpenAsync()
    {
        _volumes = await Task.Run(DiskVolume.ReadAll);
        ShowVolumes();
    }

    public void ApplyLanguage()
    {
        ShowAll();
    }

    private async Task ScanAsync(string path)
    {
        if (IsBusy)
        {
            return;
        }
        _target = path;
        _released = false;
        var result = await RunScanAsync(path);
        if (_released)
        {
            ShowAll();
            return;
        }
        if (result is not { } tree)
        {
            ShowAll();
            return;
        }
        _target = tree.RootPath;
        _tree = tree;
        _selected = _scope = DiskScanTree.Root;
        _detail = null;
        _extension = null;
        _expanded.Clear();
        _showAll.Clear();
        _queue.Clear();
        _searchShow = null;
        ShowAll();
        if (SearchBox.Text.Trim().Length > 0)
        {
            await SearchAsync();
        }
        var root = tree[DiskScanTree.Root];
        StatusChanged?.Invoke(tree.WasCancelled
            ? Text("DiskScanStoppedFmt", tree.RootPath, root.Files)
            : Text("DiskScanDoneFmt", tree.RootPath, root.Files, FormatSize(root.Allocated), tree.Duration.TotalSeconds));
    }

    private async Task RescanFolderAsync(int index)
    {
        if (_tree is not { } tree || IsBusy || !tree.Exists(index))
        {
            return;
        }
        if (index == DiskScanTree.Root)
        {
            await ScanAsync(tree.RootPath);
            return;
        }
        string path = tree.PathOf(index);
        if (await RunScanAsync(path) is { WasCancelled: false } scan && _tree == tree)
        {
            tree.Replace(index, scan);
            CleanSelections();
            StatusChanged?.Invoke(Text("DiskScanDoneFmt", path, tree[index].Files, FormatSize(tree[index].Allocated), scan.Duration.TotalSeconds));
        }
        await SearchAsync();
        ShowAll();
    }

    private async Task<DiskScanTree?> RunScanAsync(string path)
    {
        using var cancel = new CancellationTokenSource();
        _scan = cancel;
        IssuesPopup.IsOpen = false;
        BusyText.Text = Text("DiskScanning");
        BusyPathText.Text = path;
        StopBtn.IsEnabled = true;
        ShowBusy();
        // Created here, so that the reports arrive on this thread.
        var progress = new Progress<DiskScanProgress>(p =>
        {
            BusyText.Text = Text("DiskScanningFmt", p.Files, p.Folders, FormatSize(p.Allocated));
            BusyPathText.Text = p.Path;
        });
        try
        {
            _volumes = await Task.Run(DiskVolume.ReadAll);
            return await Task.Run(() => DiskUsageScanner.Scan(path, ((IProgress<DiskScanProgress>)progress).Report, cancel.Token));
        }
        catch (Exception ex)
        {
            StatusChanged?.Invoke(ex.InnerException?.Message ?? ex.Message);
            return null;
        }
        finally
        {
            _scan = null;
            ShowBusy();
            // Scanning leaves much more garbage than the result takes.
            MemorySaver.CleanUpSoon();
        }
    }

    private void WatchWindow()
    {
        // Other tabs hide this one too, but only a hidden window means that the user is done for now.
        if (Window.GetWindow(this) is { } window)
        {
            window.IsVisibleChanged -= OnWindowVisibleChanged;
            window.IsVisibleChanged += OnWindowVisibleChanged;
        }
    }

    private void OnWindowVisibleChanged(object sender, DependencyPropertyChangedEventArgs e)
    {
        _releaseTimer.Stop();
        if (e.NewValue is false)
        {
            _releaseTimer.Start();
        }
    }

    /// <summary>Drops the result and stops a scan. A deletion goes on.</summary>
    public void Release()
    {
        _releaseTimer.Stop();
        _scan?.Cancel();
        if (_tree is null && _scan is null)
        {
            return;
        }
        _tree = null;
        _released = true;
        _detail = null;
        _searchShow = null;
        _queue.Clear();
        _expanded.Clear();
        _showAll.Clear();
        ShowAll();
        MemorySaver.CleanUpSoon();
    }

    // ---- Showing ----

    private void ShowAll()
    {
        TargetText.Text = _target;
        ShowVolumes();
        ShowIssues();
        ShowQueue();
        ShowMode();
        ShowTree();
        ShowDetail();
        ShowSelection();
        ShowLists();
        ShowBusy();
    }

    private void ShowBusy()
    {
        MainPanel.IsEnabled = !IsBusy;
        MainPanel.Opacity = IsBusy ? 0.35 : 1;
        BusyPanel.Visibility = IsBusy ? Visibility.Visible : Visibility.Collapsed;
        StopBtn.Visibility = _scan is not null ? Visibility.Visible : Visibility.Collapsed;
        RescanBtn.IsEnabled = !IsBusy;
    }

    private void ShowVolumes() => VolumeList.ItemsSource = _volumes.Select(v => new DiskVolumeRow(
        v.Path,
        v.Label.Length > 0 ? $"{v.Label} ({v.Path.TrimEnd('\\')})" : v.Path,
        v.IsRemovable ? "\uE88E" : "\uEDA2",
        Text("DiskFreeFmt", FormatSize(v.Free)),
        Text("DiskVolumeFmt", FormatSize(v.Used), FormatSize(v.Total), FormatSize(v.Free)),
        v.UsedPercent,
        v.UsedPercent >= 90 ? FullBrush : v.UsedPercent >= 75 ? NearlyFullBrush : (Brush)FindResource("AccentPrimary"))).ToList();

    private void ShowIssues()
    {
        int count = _tree?.IssueCount ?? 0;
        IssuesBtn.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
        IssuesBtn.Content = Text("DiskIssuesFmt", count);
    }

    private void ShowMode()
    {
        TreeModeBtn.IsChecked = !_largeMode;
        LargeModeBtn.IsChecked = _largeMode;
        TreeGrid.Visibility = _largeMode ? Visibility.Collapsed : Visibility.Visible;
        LargeGrid.Visibility = _largeMode && _detail is null ? Visibility.Visible : Visibility.Collapsed;
        DetailPanel.Visibility = _largeMode && _detail is not null ? Visibility.Visible : Visibility.Collapsed;
        ScopeBtn.Visibility = _largeMode && _scope != DiskScanTree.Root ? Visibility.Visible : Visibility.Collapsed;
        FilterBtn.Visibility = _largeMode && _extension is not null ? Visibility.Visible : Visibility.Collapsed;
        // An underscore would mark an access key in plain text.
        ScopeBtn.Content = new TextBlock { Text = (_tree is null ? "" : _tree.NameOf(_scope)) + "  ×", TextTrimming = TextTrimming.CharacterEllipsis };
        FilterBtn.Content = new TextBlock { Text = ExtensionName(_extension ?? "") + "  ×", TextTrimming = TextTrimming.CharacterEllipsis };
        TypesScopeText.Text = _tree is null ? "" : Text("DiskTypesScopeFmt", _tree.NameOf(_scope));
        TypesScopeText.ToolTip = _tree?.PathOf(_scope);
        ShowEmpty();
    }

    private void ShowEmpty()
    {
        bool empty = _detail is null && (_largeMode ? LargeGrid : TreeGrid).Items.Count == 0;
        EmptyText.Visibility = empty ? Visibility.Visible : Visibility.Collapsed;
        EmptyText.Text = Text(_tree is null ? "DiskEmptyHint" : "DiskNoMatches");
    }

    private static string ExtensionName(string extension) => extension.Length > 0 ? extension : Text("DiskNoExtension");

    private void ShowSelection()
    {
        var node = _tree?[_selected];
        SelectedText.Text = _tree?.PathOf(_selected) ?? "-";
        SizeText.Text = node is { } n1 ? FormatSize(n1.Size) : "-";
        AllocatedText.Text = node is { } n2 ? FormatSize(n2.Allocated) : "-";
        FilesText.Text = node?.Files.ToString("N0") ?? "-";
        FoldersText.Text = node?.Folders.ToString("N0") ?? "-";
        RevealBtn.IsEnabled = _tree is not null;
        DeleteBtn.IsEnabled = CanDelete(_selected);
        DeleteBtn.ToolTip = _tree is null || CanDelete(_selected) ? null : Text(_selected == DiskScanTree.Root ? "DiskSelectHint" : "DiskProtectedHint");
    }

    private bool CanDelete(int index) => _tree is { } tree && index != DiskScanTree.Root && !DiskDeletion.IsProtected(tree.PathOf(index));

    private void ShowTree()
    {
        var rows = new List<DiskRow>();
        if (_tree is { } tree)
        {
            AddRows(tree, DiskScanTree.Root, 0, rows);
        }
        var scroll = FindChild<ScrollViewer>(TreeGrid);
        double offset = scroll?.VerticalOffset ?? 0;
        bool focused = TreeGrid.IsKeyboardFocusWithin;
        _updating = true;
        TreeGrid.ItemsSource = rows;
        TreeGrid.SelectedItem = rows.Find(r => r.IsNode && r.Index == _selected);
        _updating = false;
        scroll?.ScrollToVerticalOffset(offset);
        if (focused)
        {
            FocusSelected(TreeGrid);
        }
        ShowEmpty();
    }

    private void AddRows(DiskScanTree tree, int folder, int depth, List<DiskRow> rows)
    {
        var children = tree.Children(folder, _sort, _ascending);
        if (_searchShow is { } show)
        {
            children.RemoveAll(i => i >= show.Length || !show[i]);
        }
        var indent = new Thickness(Math.Min(depth, MaxDepthIndent) * 14, 0, 0, 0);
        int count = _showAll.Contains(folder) ? children.Count : Math.Min(children.Count, MaxChildren);
        foreach (int index in children.Take(count))
        {
            var node = tree[index];
            bool expandable = node.IsFolder && tree.HasChildren(index);
            bool expanded = expandable && _expanded.Contains(index);
            rows.Add(new DiskRow
            {
                Index = index,
                Name = tree.NameOf(index),
                Icon = node.IsLink ? "\uE71B" : node.IsFolder ? "\uE8D5" : "\uE8A5",
                Brush = node.IsFolder ? FolderBrush : BrushFor(tree.ExtensionOf(index)),
                Indent = indent,
                HasChildren = expandable,
                IsExpanded = expanded,
                CanDelete = CanDelete(index),
                IsQueued = _queue.Contains(index),
                Percent = tree.PercentOfParent(index),
                Size = FormatSize(node.Size),
                Allocated = FormatSize(node.Allocated),
                Files = node.Files.ToString("N0"),
                Folders = node.Folders.ToString("N0")
            });
            if (expanded)
            {
                AddRows(tree, index, depth + 1, rows);
            }
        }
        if (count < children.Count)
        {
            rows.Add(new DiskRow { Index = folder, IsNode = false, Name = Text("DiskShowMoreFmt", children.Count - count), Indent = indent });
        }
    }

    /// <summary>Reads the large files and the file types in the background, because a drive can have millions of files.</summary>
    private async void ShowLists()
    {
        int version = ++_listVersion;
        if (_tree is not { } tree)
        {
            LargeGrid.ItemsSource = null;
            TypeGrid.ItemsSource = null;
            ShowEmpty();
            return;
        }
        int scope = _scope;
        string? extension = _extension;
        string search = SearchBox.Text.Trim();
        var (files, types) = await Task.Run(() => (tree.LargestFiles(scope, extension, search), tree.FileTypes(scope)));
        if (version != _listVersion)
        {
            return;
        }
        _updating = true;
        LargeGrid.ItemsSource = files.Where(tree.Exists).Select(i => CreateFileRow(tree, i, scope)).ToList();
        LargeGrid.SelectedItem = LargeGrid.Items.OfType<DiskRow>().FirstOrDefault(r => r.Index == _selected);
        var typeRows = types.Select(t => new DiskTypeRow(t.Extension, ExtensionName(t.Extension), BrushFor(t.Extension), t.Percent,
            FormatSize(t.Allocated), t.Files.ToString("N0"))).ToList();
        TypeGrid.ItemsSource = typeRows;
        TypeGrid.SelectedItem = typeRows.Find(t => t.Extension == _extension);
        _updating = false;
        ShowEmpty();
    }

    private DiskRow CreateFileRow(DiskScanTree tree, int index, int scope)
    {
        var node = tree[index];
        return new DiskRow
        {
            Index = index,
            Name = tree.NameOf(index),
            Location = tree.PathOf(index, scope),
            Brush = BrushFor(tree.ExtensionOf(index)),
            CanDelete = CanDelete(index),
            IsQueued = _queue.Contains(index),
            Percent = tree.PercentOf(index, scope),
            Size = FormatSize(node.Size),
            Allocated = FormatSize(node.Allocated)
        };
    }

    private void ShowDetail()
    {
        if (_tree is not { } tree || _detail is not { } index)
        {
            return;
        }
        var node = tree[index];
        DetailSwatch.Background = BrushFor(tree.ExtensionOf(index));
        DetailName.Text = tree.NameOf(index);
        DetailAllocated.Text = FormatSize(node.Allocated);
        DetailSize.Text = FormatSize(node.Size);
        DetailPercent.Text = $"{tree.PercentOf(index, _scope):0.00}%";
        DetailModified.Text = node.Modified > 0 ? DateTime.FromFileTime(node.Modified).ToString("g") : "-";
        DetailPath.Text = tree.PathOf(index);
        DetailRecycleBtn.IsEnabled = DetailDeleteBtn.IsEnabled = CanDelete(index);
        var parent = tree[node.Parent];
        ParentText.Text = Text("DiskParentFmt", tree.NameOf(node.Parent), FormatSize(parent.Allocated), parent.Files);
        ParentRecycleBtn.IsEnabled = CanDelete(node.Parent);
        var siblings = tree.Children(node.Parent, DiskSort.Allocated, false).Where(i => i != index && !tree[i].IsFolder).Take(MaxSiblings)
            .Select(i => CreateFileRow(tree, i, node.Parent)).ToList();
        SiblingList.ItemsSource = siblings;
        SiblingsPanel.Visibility = siblings.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private static T? FindChild<T>(DependencyObject parent) where T : DependencyObject
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(parent); i++)
        {
            var child = VisualTreeHelper.GetChild(parent, i);
            if ((child as T ?? FindChild<T>(child)) is { } found)
            {
                return found;
            }
        }
        return null;
    }

    /// <summary>The list replaces its rows, which would send the keyboard back to the start.</summary>
    private static void FocusSelected(DataGrid grid)
    {
        if (grid.SelectedItem is not { } row)
        {
            return;
        }
        grid.UpdateLayout();
        grid.ScrollIntoView(row);
        grid.CurrentCell = new DataGridCellInfo(row, grid.Columns[1]);
        if (grid.ItemContainerGenerator.ContainerFromItem(row) is DataGridRow container)
        {
            FindChild<DataGridCell>(container)?.Focus();
        }
    }

    // ---- Selecting ----

    private void Select(int index, bool changeScope)
    {
        if (_tree is not { } tree)
        {
            return;
        }
        _selected = index;
        ShowSelection();
        int scope = changeScope ? tree.FolderOf(index) : _scope;
        if (scope != _scope)
        {
            _scope = scope;
            ShowMode();
            ShowLists();
        }
    }

    private void SetMode(bool large)
    {
        _detail = null;
        if (_tree is not null)
        {
            // The large files belong to the folder that is selected in the tree.
            _selected = large ? _scope : _selected;
        }
        _largeMode = large;
        ShowMode();
        ShowTree();
        ShowSelection();
        ShowLists();
    }

    private void OpenDetail(int index)
    {
        _detail = index;
        Select(index, changeScope: false);
        ShowMode();
        ShowDetail();
        BackBtn.Focus();
    }

    private void Locate(int index)
    {
        if (_tree is not { } tree)
        {
            return;
        }
        for (int i = tree[index].Parent; i > DiskScanTree.Root; i = tree[i].Parent)
        {
            _expanded.Add(i);
        }
        // Otherwise the search or a long folder could hide it.
        SearchBox.Clear();
        _searchTimer.Stop();
        _searchShow = null;
        if (tree[index].Parent >= 0 && tree[tree[index].Parent].ChildCount > MaxChildren)
        {
            _showAll.Add(tree[index].Parent);
        }
        _selected = index;
        _scope = tree.FolderOf(index);
        SetMode(false);
        FocusSelected(TreeGrid);
    }

    private void ToggleExpanded(int index)
    {
        if (!_expanded.Remove(index))
        {
            _expanded.Add(index);
        }
        ShowTree();
    }

    private void SetExtension(string? extension)
    {
        _extension = extension;
        if (extension is not null)
        {
            SetMode(true);
            return;
        }
        ShowMode();
        ShowLists();
    }

    /// <summary>Drops everything that no longer exists.</summary>
    private void CleanSelections()
    {
        if (_tree is not { } tree)
        {
            return;
        }
        _queue.RemoveWhere(i => !tree.Exists(i));
        _expanded.RemoveWhere(i => !tree.Exists(i));
        if (!tree.Exists(_scope))
        {
            _scope = DiskScanTree.Root;
        }
        if (_detail is { } detail && !tree.Exists(detail))
        {
            _detail = null;
        }
        if (!tree.Exists(_selected))
        {
            _selected = _scope;
        }
    }

    private async Task SearchAsync()
    {
        string search = SearchBox.Text.Trim();
        bool[]? show = _tree is { } tree && search.Length > 0 ? await Task.Run(() => tree.Search(search)) : null;
        if (search != SearchBox.Text.Trim())
        {
            return;
        }
        _searchShow = show;
        _detail = null;
        ShowMode();
        ShowTree();
        ShowLists();
    }

    // ---- Deleting ----

    private async Task DeleteAsync(IEnumerable<int> selection, bool recycle)
    {
        if (_tree is not { } tree || IsBusy)
        {
            return;
        }
        var wanted = selection.Where(i => tree.Exists(i) && CanDelete(i)).ToHashSet();
        // What is inside another selected folder goes with it.
        var targets = wanted.Where(i =>
        {
            for (int parent = tree[i].Parent; parent >= 0; parent = tree[parent].Parent)
            {
                if (wanted.Contains(parent))
                {
                    return false;
                }
            }
            return true;
        }).OrderByDescending(i => tree[i].Allocated).ToList();
        if (targets.Count == 0 || !Confirm(tree, targets, recycle))
        {
            return;
        }

        _deleting = true;
        BusyText.Text = Text(recycle ? "DiskRecycling" : "DiskDeleting");
        BusyPathText.Text = "";
        ShowBusy();
        nint owner = Window.GetWindow(this) is { } window ? new WindowInteropHelper(window).Handle : 0;
        int deleted = 0;
        int failed = 0;
        int cancelled = 0;
        long bytes = 0;
        string reason = "";
        try
        {
            foreach (int index in targets)
            {
                string path = tree.PathOf(index);
                BusyPathText.Text = path;
                long size = tree[index].Allocated;
                var result = await Task.Run(() => recycle ? DiskDeletion.Recycle(path, owner) : DiskDeletion.Delete(path));
                if (result.Status == DiskDeleteStatus.Deleted)
                {
                    deleted++;
                    bytes += size;
                    tree.Remove(index);
                    continue;
                }
                if (tree[index].IsFolder && !tree[index].IsLink)
                {
                    // A part may be gone, so look again instead of guessing.
                    var left = await Task.Run(() => DiskUsageScanner.Scan(path));
                    bytes += Math.Max(0, size - left[DiskScanTree.Root].Allocated);
                    tree.Replace(index, left);
                }
                if (result.Status == DiskDeleteStatus.Cancelled)
                {
                    cancelled++;
                    break;
                }
                failed++;
                reason = reason.Length > 0 ? reason : result.Message ?? Text($"DiskDelete_{result.Status}");
            }
            _volumes = await Task.Run(DiskVolume.ReadAll);
        }
        catch (Exception ex)
        {
            failed++;
            reason = ex.Message;
        }
        finally
        {
            _deleting = false;
        }
        CleanSelections();
        ShowAll();
        string summary = Text(recycle ? "DiskRecycledFmt" : "DiskDeletedFmt", deleted, FormatSize(bytes));
        StatusChanged?.Invoke(failed > 0 ? $"{summary} {Text("DiskFailedFmt", failed, reason)}"
            : cancelled > 0 ? $"{summary} {Text("DiskDeleteStopped")}"
            : summary);
        if (_released)
        {
            // The window was closed in the meantime, and this method still held the result.
            MemorySaver.CleanUpSoon();
        }
    }

    private bool Confirm(DiskScanTree tree, List<int> targets, bool recycle)
    {
        var lines = targets.Take(MaxConfirmLines).Select(i => $"•  {tree.PathOf(i)} ({FormatSize(tree[i].Allocated)})").ToList();
        if (targets.Count > MaxConfirmLines)
        {
            lines.Add(Text("DiskConfirmMoreFmt", targets.Count - MaxConfirmLines));
        }
        string text = Text(recycle ? "DiskRecycleConfirmFmt" : "DiskDeleteConfirmFmt",
            targets.Count, FormatSize(targets.Sum(i => tree[i].Allocated)), string.Join("\n", lines));
        return System.Windows.MessageBox.Show(Window.GetWindow(this)!, text, "MinimalAD",
            MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes;
    }

    private void SetQueued(int index, bool queued)
    {
        if (queued && CanDelete(index))
        {
            _queue.Add(index);
        }
        else
        {
            _queue.Remove(index);
        }
        ShowQueue();
    }

    private void ShowQueue()
    {
        foreach (var row in TreeGrid.Items.OfType<DiskRow>().Concat(LargeGrid.Items.OfType<DiskRow>()).Where(r => r.IsNode && r.IsQueued != _queue.Contains(r.Index)))
        {
            row.IsQueued = !row.IsQueued;
        }
        QueueBar.Visibility = _queue.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (_tree is { } tree)
        {
            // Files inside a checked folder are not counted twice.
            long bytes = _queue.Where(i =>
            {
                for (int parent = tree[i].Parent; parent >= 0; parent = tree[parent].Parent)
                {
                    if (_queue.Contains(parent))
                    {
                        return false;
                    }
                }
                return true;
            }).Sum(i => tree[i].Allocated);
            QueueText.Text = Text("DiskQueueFmt", _queue.Count, FormatSize(bytes));
        }
    }

    // ---- Menus ----

    private ContextMenu CreateMenu() => new() { Style = (Style)FindResource("Menu") };

    private void AddMenuItem(ContextMenu menu, string text, Action action, bool enabled = true)
    {
        // As a text block, because an underscore would mark an access key in plain text.
        var item = new MenuItem { Header = new TextBlock { Text = text }, Style = (Style)FindResource("MenuRow"), IsEnabled = enabled };
        System.Windows.Automation.AutomationProperties.SetName(item, text);
        item.Click += (_, _) => action();
        menu.Items.Add(item);
    }

    private static void OpenMenu(ContextMenu menu, UIElement? below)
    {
        menu.PlacementTarget = below;
        menu.Placement = below is null ? System.Windows.Controls.Primitives.PlacementMode.MousePoint : System.Windows.Controls.Primitives.PlacementMode.Bottom;
        menu.VerticalOffset = below is null ? 0 : 4;
        menu.IsOpen = true;
    }

    private void OnTargetClick(object sender, RoutedEventArgs e)
    {
        var menu = CreateMenu();
        foreach (var volume in _volumes)
        {
            AddMenuItem(menu, volume.Label.Length > 0 ? $"{volume.Path}  {volume.Label}" : volume.Path, () => _ = ScanAsync(volume.Path));
        }
        string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        foreach (string folder in new[]
                 {
                     profile, Path.Join(profile, "Downloads"), Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                     Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles)
                 }.Where(Directory.Exists))
        {
            AddMenuItem(menu, folder, () => _ = ScanAsync(folder));
        }
        AddMenuItem(menu, Text("DiskChooseFolder"), ChooseFolder);
        OpenMenu(menu, TargetBtn);
    }

    private void ChooseFolder()
    {
        var dialog = new Microsoft.Win32.OpenFolderDialog { Title = Text("DiskTarget"), InitialDirectory = _target };
        if (dialog.ShowDialog(Window.GetWindow(this)) == true)
        {
            _ = ScanAsync(dialog.FolderName);
        }
    }

    private void OnDeleteClick(object sender, RoutedEventArgs e)
    {
        var menu = CreateMenu();
        int index = _selected;
        AddMenuItem(menu, Text("DiskRecycle"), () => _ = DeleteAsync([index], true));
        AddMenuItem(menu, Text("DiskDeletePermanently"), () => _ = DeleteAsync([index], false));
        OpenMenu(menu, DeleteBtn);
    }

    private void OnRowRightClick(object sender, MouseButtonEventArgs e)
    {
        if (RowAt(e.OriginalSource) is not { IsNode: true } row || _tree is not { } tree)
        {
            return;
        }
        e.Handled = true;
        ((DataGrid)sender).SelectedItem = row;
        var menu = CreateMenu();
        AddMenuItem(menu, Text("DiskReveal"), () => Reveal(row.Index));
        AddMenuItem(menu, Text("DiskCopyPath"), () => CopyPath(row.Index));
        if (tree[row.Index] is { IsFolder: true, IsLink: false })
        {
            AddMenuItem(menu, Text("DiskRescanFolder"), () => _ = RescanFolderAsync(row.Index));
        }
        else if (_largeMode)
        {
            AddMenuItem(menu, Text("DiskLocate"), () => Locate(row.Index));
        }
        if (row.CanDelete)
        {
            AddMenuItem(menu, Text(row.IsQueued ? "DiskQueueRemove" : "DiskQueueAdd"), () => SetQueued(row.Index, !row.IsQueued));
            AddMenuItem(menu, Text("DiskRecycle"), () => _ = DeleteAsync([row.Index], true));
            AddMenuItem(menu, Text("DiskDeletePermanently"), () => _ = DeleteAsync([row.Index], false));
        }
        OpenMenu(menu, null);
    }

    private void Reveal(int index)
    {
        if (_tree is not { } tree)
        {
            return;
        }
        string path = tree.PathOf(index);
        if (!Path.Exists(path))
        {
            StatusChanged?.Invoke(Text("DiskGone"));
            return;
        }
        try
        {
            using var explorer = Process.Start("explorer.exe", index == DiskScanTree.Root ? $"\"{path}\"" : $"/select,\"{path}\"");
        }
        catch (Exception ex) when (ex is Win32Exception or InvalidOperationException)
        {
            StatusChanged?.Invoke(ex.Message);
        }
    }

    private void CopyPath(int index)
    {
        if (_tree is not { } tree)
        {
            return;
        }
        try
        {
            System.Windows.Clipboard.SetText(tree.PathOf(index));
            StatusChanged?.Invoke(Text("DiskPathCopied"));
        }
        catch (ExternalException ex)
        {
            // Another program is using the clipboard.
            StatusChanged?.Invoke(ex.Message);
        }
    }

    // ---- Events ----

    /// <summary>The row below the mouse, or null on headers, scroll bars and empty space.</summary>
    private static DiskRow? RowAt(object source) => ContainerAt(source)?.Item as DiskRow;

    private static DataGridRow? ContainerAt(object source)
    {
        var element = source as DependencyObject;
        while (element is not null and not DataGridRow)
        {
            element = element is Visual ? VisualTreeHelper.GetParent(element) : LogicalTreeHelper.GetParent(element);
        }
        return element as DataGridRow;
    }

    private async void OnRescanClick(object sender, RoutedEventArgs e) => await ScanAsync(_target);

    private void OnStopClick(object sender, RoutedEventArgs e)
    {
        StopBtn.IsEnabled = false;
        _scan?.Cancel();
    }

    private async void OnVolumeClick(object sender, RoutedEventArgs e) => await ScanAsync(((DiskVolumeRow)((FrameworkElement)sender).DataContext).Path);

    private void OnIssuesClick(object sender, RoutedEventArgs e)
    {
        IssuesText.Text = string.Join("\n", _tree?.Issues.Select(i => $"{i.Path}\n    {i.Reason}") ?? []);
        IssuesPopup.IsOpen = true;
    }

    private void OnRevealClick(object sender, RoutedEventArgs e) => Reveal(_selected);

    private void OnCopyPathClick(object sender, RoutedEventArgs e) => CopyPath(_selected);

    private void OnTreeModeClick(object sender, RoutedEventArgs e) => SetMode(false);

    private void OnLargeModeClick(object sender, RoutedEventArgs e) => SetMode(true);

    private void OnSearchChanged(object sender, TextChangedEventArgs e)
    {
        _searchTimer.Stop();
        _searchTimer.Start();
    }

    private void OnScopeResetClick(object sender, RoutedEventArgs e)
    {
        _scope = DiskScanTree.Root;
        SetMode(true);
    }

    private void OnFilterResetClick(object sender, RoutedEventArgs e)
    {
        _detail = null;
        SetExtension(null);
    }

    private void OnTreeSorting(object sender, DataGridSortingEventArgs e)
    {
        // Sorted here, folder by folder. The grid would mix all levels.
        e.Handled = true;
        var sort = Enum.Parse<DiskSort>(e.Column.SortMemberPath);
        _ascending = sort == _sort ? !_ascending : sort == DiskSort.Name;
        _sort = sort;
        foreach (var column in TreeGrid.Columns)
        {
            column.SortDirection = null;
        }
        e.Column.SortDirection = _ascending ? ListSortDirection.Ascending : ListSortDirection.Descending;
        ShowTree();
    }

    private void OnTreeSizeChanged(object sender, SizeChangedEventArgs e)
    {
        ColTreeFiles.Visibility = e.NewSize.Width >= 560 ? Visibility.Visible : Visibility.Collapsed;
        ColTreeFolders.Visibility = e.NewSize.Width >= 650 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnLargeSizeChanged(object sender, SizeChangedEventArgs e) =>
        ColLargeSize.Visibility = e.NewSize.Width >= 540 ? Visibility.Visible : Visibility.Collapsed;

    private void OnTreeSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_updating && TreeGrid.SelectedItem is DiskRow { IsNode: true } row)
        {
            Select(row.Index, changeScope: true);
        }
    }

    private void OnExpanderClick(object sender, RoutedEventArgs e) => ToggleExpanded(((DiskRow)((FrameworkElement)sender).DataContext).Index);

    private void OnTreeDoubleClick(object sender, MouseButtonEventArgs e)
    {
        if (e.ChangedButton != MouseButton.Left || RowAt(e.OriginalSource) is not { } row || IsInButton(e.OriginalSource))
        {
            return;
        }
        Activate(row);
    }

    private void Activate(DiskRow row)
    {
        if (!row.IsNode)
        {
            _showAll.Add(row.Index);
            ShowTree();
        }
        else if (row.HasChildren)
        {
            ToggleExpanded(row.Index);
        }
        else
        {
            Reveal(row.Index);
        }
    }

    private static bool IsInButton(object source)
    {
        var element = source as DependencyObject;
        while (element is not null and not DataGridRow)
        {
            if (element is System.Windows.Controls.Primitives.ButtonBase)
            {
                return true;
            }
            element = element is Visual ? VisualTreeHelper.GetParent(element) : LogicalTreeHelper.GetParent(element);
        }
        return false;
    }

    private void OnTreeKeyDown(object sender, KeyEventArgs e)
    {
        if (TreeGrid.SelectedItem is not DiskRow row || Keyboard.Modifiers != ModifierKeys.None)
        {
            return;
        }
        if (e.Key == Key.Enter)
        {
            e.Handled = true;
            Activate(row);
        }
        else if (row.HasChildren && (e.Key == Key.Right && !row.IsExpanded || e.Key == Key.Left && row.IsExpanded))
        {
            e.Handled = true;
            ToggleExpanded(row.Index);
        }
    }

    private void OnLargeSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_updating && LargeGrid.SelectedItem is DiskRow row)
        {
            Select(row.Index, changeScope: false);
        }
    }

    private void OnLargeClick(object sender, MouseButtonEventArgs e)
    {
        if (RowAt(e.OriginalSource) is { } row && !IsInButton(e.OriginalSource))
        {
            OpenDetail(row.Index);
        }
    }

    private void OnLargeKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Enter && LargeGrid.SelectedItem is DiskRow row && !IsInButton(e.OriginalSource))
        {
            e.Handled = true;
            OpenDetail(row.Index);
        }
    }

    private void OnTypeClick(object sender, MouseButtonEventArgs e)
    {
        if (ContainerAt(e.OriginalSource)?.Item is DiskTypeRow row)
        {
            SetExtension(row.Extension == _extension ? null : row.Extension);
        }
    }

    private void OnTypeKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Enter && TypeGrid.SelectedItem is DiskTypeRow row)
        {
            e.Handled = true;
            SetExtension(row.Extension == _extension ? null : row.Extension);
        }
    }

    private void OnBackClick(object sender, RoutedEventArgs e) => SetMode(true);

    private void OnLocateClick(object sender, RoutedEventArgs e) => Locate(_selected);

    private void OnParentLocateClick(object sender, RoutedEventArgs e)
    {
        if (_tree is { } tree)
        {
            Locate(tree[_selected].Parent);
        }
    }

    private void OnSiblingClick(object sender, RoutedEventArgs e) => OpenDetail(((DiskRow)((FrameworkElement)sender).DataContext).Index);

    private void OnQueueCheckClick(object sender, RoutedEventArgs e)
    {
        var box = (System.Windows.Controls.CheckBox)sender;
        SetQueued(((DiskRow)box.DataContext).Index, box.IsChecked == true);
    }

    private void OnQueueClearClick(object sender, RoutedEventArgs e)
    {
        _queue.Clear();
        ShowQueue();
    }

    private async void OnQueueRecycleClick(object sender, RoutedEventArgs e) => await DeleteAsync(_queue.ToList(), true);

    private async void OnQueueDeleteClick(object sender, RoutedEventArgs e) => await DeleteAsync(_queue.ToList(), false);

    private void OnRowRevealClick(object sender, RoutedEventArgs e) => Reveal(((DiskRow)((FrameworkElement)sender).DataContext).Index);

    private async void OnRowRecycleClick(object sender, RoutedEventArgs e) =>
        await DeleteAsync([((DiskRow)((FrameworkElement)sender).DataContext).Index], true);

    private async void OnDetailRecycleClick(object sender, RoutedEventArgs e) => await DeleteAsync([_selected], true);

    private async void OnDetailDeleteClick(object sender, RoutedEventArgs e) => await DeleteAsync([_selected], false);

    private async void OnParentRecycleClick(object sender, RoutedEventArgs e)
    {
        if (_tree is { } tree)
        {
            await DeleteAsync([tree[_selected].Parent], true);
        }
    }
}
