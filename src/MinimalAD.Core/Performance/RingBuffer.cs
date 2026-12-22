namespace MinimalAD.Core.Performance;

/// <summary>
/// Fixed-capacity circular buffer with zero heap allocations after construction.
/// </summary>
public sealed class RingBuffer<T> where T : struct
{
    private readonly T[] _items;
    private int _head; // Next write index
    private int _count;

    public RingBuffer(int capacity)
    {
        if (capacity <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(capacity));
        }
        _items = new T[capacity];
    }

    public int Capacity => _items.Length;
    public int Count => _count;

    public void Push(in T item)
    {
        _items[_head] = item;
        _head = (_head + 1) % _items.Length;
        if (_count < _items.Length)
        {
            _count++;
        }
    }

    public void Clear()
    {
        _head = 0;
        _count = 0;
    }

    /// <summary>
    /// Copies up to destination.Length of the most recent items in chronological order (oldest -> newest).
    /// Returns the number of items copied.
    /// </summary>
    public int CopyRecentTo(Span<T> destination)
    {
        int toCopy = Math.Min(_count, destination.Length);
        if (toCopy == 0)
        {
            return 0;
        }

        int start = (_head - toCopy + _items.Length) % _items.Length;
        int firstChunk = Math.Min(toCopy, _items.Length - start);
        _items.AsSpan(start, firstChunk).CopyTo(destination);

        int remaining = toCopy - firstChunk;
        if (remaining > 0)
        {
            _items.AsSpan(0, remaining).CopyTo(destination.Slice(firstChunk));
        }

        return toCopy;
    }

    public T[] ToArray(int maxItems = int.MaxValue)
    {
        int n = Math.Min(_count, maxItems);
        if (n == 0)
        {
            return Array.Empty<T>();
        }
        var result = new T[n];
        CopyRecentTo(result);
        return result;
    }
}
