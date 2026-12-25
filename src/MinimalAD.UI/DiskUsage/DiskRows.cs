using System.ComponentModel;
using System.Windows;
using System.Windows.Media;
using Brush = System.Windows.Media.Brush;

namespace MinimalAD.UI.DiskUsage;

/// <summary>A file or folder in one of the lists, or the line that shows the rest of a very long folder.</summary>
internal sealed class DiskRow : INotifyPropertyChanged
{
    private bool _isQueued;

    public event PropertyChangedEventHandler? PropertyChanged;

    /// <summary>The place in the tree. For the line that shows the rest, that of the folder.</summary>
    public required int Index { get; init; }
    public required string Name { get; init; }
    public bool IsNode { get; init; } = true;
    public string Location { get; init; } = "";
    public string Icon { get; init; } = "";
    public Brush? Brush { get; init; }
    public Thickness Indent { get; init; }
    public bool HasChildren { get; init; }
    public bool IsExpanded { get; init; }
    public bool CanDelete { get; init; }
    public double Percent { get; init; }
    public string PercentText => $"{Percent:0.0}%";
    public string Size { get; init; } = "";
    public string Allocated { get; init; } = "";
    public string Files { get; init; } = "";
    public string Folders { get; init; } = "";

    public Visibility ExpanderVisibility => HasChildren ? Visibility.Visible : Visibility.Hidden;
    public string ExpanderGlyph => IsExpanded ? "\uE70D" : "\uE76C";

    public bool IsQueued
    {
        get => _isQueued;
        set
        {
            _isQueued = value;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(IsQueued)));
        }
    }
}

internal sealed record DiskTypeRow(string Extension, string Name, Brush Brush, double Percent, string Allocated, string Files)
{
    public string PercentText => $"{Percent:0.0}%";
}

internal sealed record DiskVolumeRow(string Path, string Name, string Icon, string Free, string Usage, double Percent, Brush Brush);
