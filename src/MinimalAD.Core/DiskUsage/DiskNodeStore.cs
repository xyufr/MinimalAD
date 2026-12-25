using System.Runtime.InteropServices;

namespace MinimalAD.Core.DiskUsage;

/// <summary>
/// A list that grows in blocks. Unlike an array that doubles, it never copies its content, leaves no large garbage and
/// has little unused space.
/// </summary>
internal sealed class BlockList<T> where T : struct
{
    private const int Shift = 13;
    private const int BlockSize = 1 << Shift;

    private readonly List<T[]> _blocks = [];

    public int Count { get; private set; }

    public ref T this[int index]
    {
        get
        {
            ArgumentOutOfRangeException.ThrowIfGreaterThanOrEqual((uint)index, (uint)Count);
            return ref _blocks[index >> Shift][index & (BlockSize - 1)];
        }
    }

    public void Add(in T item)
    {
        if (Count == _blocks.Count << Shift)
        {
            _blocks.Add(new T[BlockSize]);
        }
        _blocks[Count >> Shift][Count & (BlockSize - 1)] = item;
        Count++;
    }
}

/// <summary>Where a <see cref="NameStore"/> keeps a name.</summary>
/// <param name="Length">In characters.</param>
internal readonly record struct NameRef(int Start, ushort Length, bool IsWide);

/// <summary>
/// Keeps millions of names without an object for each. Names take one byte per character, or two when they have characters
/// that need it. All names come back exactly as they were, even those that are not valid Unicode, because files are
/// deleted by name.
/// </summary>
internal sealed class NameStore
{
    private const int Shift = 18;
    private const int BlockSize = 1 << Shift;

    private readonly List<byte[]> _blocks = [];
    private int _used = BlockSize;

    public NameRef Add(ReadOnlySpan<char> name)
    {
        bool wide = name.ContainsAnyExceptInRange('\0', '\u00FF');
        int size = wide ? name.Length * 2 : name.Length;
        if (size > BlockSize - _used)
        {
            _blocks.Add(new byte[BlockSize]);
            _used = 0;
        }
        var place = new NameRef(checked((_blocks.Count - 1) * BlockSize + _used), checked((ushort)name.Length), wide);
        var target = _blocks[^1].AsSpan(_used, size);
        if (wide)
        {
            MemoryMarshal.AsBytes(name).CopyTo(target);
        }
        else
        {
            System.Text.Encoding.Latin1.GetBytes(name, target);
        }
        _used += size;
        return place;
    }

    public string Get(NameRef name) => string.Create(name.Length, (Store: this, Name: name), static (text, s) => s.Store.Copy(s.Name, text));

    /// <summary>Reads a name without creating an object, unless it is longer than the buffer.</summary>
    public ReadOnlySpan<char> Get(NameRef name, Span<char> buffer)
    {
        if (name.Length > buffer.Length)
        {
            return Get(name);
        }
        Copy(name, buffer);
        return buffer[..name.Length];
    }

    private void Copy(NameRef name, Span<char> target)
    {
        var source = _blocks[name.Start >> Shift].AsSpan(name.Start & (BlockSize - 1), name.IsWide ? name.Length * 2 : name.Length);
        if (name.IsWide)
        {
            source.CopyTo(MemoryMarshal.AsBytes(target));
        }
        else
        {
            System.Text.Encoding.Latin1.GetChars(source, target);
        }
    }
}
