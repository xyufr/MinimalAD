namespace MinimalAD.Core.Screenshot;

/// <summary>Ordered list of applied items with undo and redo. Adding an item discards the redo branch.</summary>
public sealed class UndoHistory<T>
{
    private readonly List<T> _applied = new();
    private readonly Stack<T> _undone = new();

    public IReadOnlyList<T> Items => _applied;
    public bool CanUndo => _applied.Count > 0;
    public bool CanRedo => _undone.Count > 0;

    public void Add(T item)
    {
        _applied.Add(item);
        _undone.Clear();
    }

    public bool Undo()
    {
        if (!CanUndo)
        {
            return false;
        }
        _undone.Push(_applied[^1]);
        _applied.RemoveAt(_applied.Count - 1);
        return true;
    }

    public bool Redo()
    {
        if (!_undone.TryPop(out var item))
        {
            return false;
        }
        _applied.Add(item);
        return true;
    }
}
