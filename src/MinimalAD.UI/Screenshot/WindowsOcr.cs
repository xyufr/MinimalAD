using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Text recognition built into Windows (Windows.Media.Ocr). It runs offline, so pictures never leave the PC.
/// The WinRT interfaces are called through their vtables because the official .NET projection would add about
/// 25 MB to a 2 MB program. Slots 0-5 belong to IInspectable; the numbers below follow the Windows metadata.
/// </summary>
internal static unsafe class WindowsOcr
{
    internal sealed record Language(string Tag, string NativeName)
    {
        // Screen readers announce ComboBox items through ToString().
        public override string ToString() => NativeName;
    }

    private const int BitmapPixelFormatBgra8 = 87;
    private const int BitmapAlphaModeIgnore = 2;
    private const int AsyncStarted = 0;
    private const int AsyncCompleted = 1;
    private const double MaxEnlargedPixels = 16_000_000;
    private const double MaxScale = 3;
    private const int Margin = 40;

    private static readonly Guid IID_IOcrEngineStatics = new("5BFFA85A-3384-3540-9940-699120D428A8");
    private static readonly Guid IID_ILanguageFactory = new("9B0252AC-0C27-44F8-B792-9793FB66C63E");
    private static readonly Guid IID_ISoftwareBitmapStatics = new("DF0385DB-672F-4A9D-806E-C2442F343E86");
    private static readonly Guid IID_ICryptographicBufferStatics = new("320B7E22-3CB0-4CDF-8663-1D28910065EB");
    private static readonly Guid IID_IAsyncInfo = new("00000036-0000-0000-C000-000000000046");

    /// <summary>Languages whose recognizer is installed; users add more in the Windows language settings.</summary>
    public static IReadOnlyList<Language> GetLanguages()
    {
        using var engines = GetFactory("Windows.Media.Ocr.OcrEngine", IID_IOcrEngineStatics);
        using var list = engines.GetObject(7);
        var languages = new Language[list.GetCount()];
        for (int i = 0; i < languages.Length; i++)
        {
            using var language = list.GetAt(i);
            languages[i] = new Language(language.GetString(6), language.GetString(8));
        }
        return languages;
    }

    /// <summary>Recognizes the text of a frozen picture on a background thread, one line of text per line.</summary>
    public static Task<string> RecognizeAsync(BitmapSource image, string languageTag, CancellationToken cancellation) =>
        Task.Run(() => Recognize(image, languageTag, cancellation), cancellation);

    private static string Recognize(BitmapSource image, string languageTag, CancellationToken cancellation)
    {
        using var engines = GetFactory("Windows.Media.Ocr.OcrEngine", IID_IOcrEngineStatics);
        uint maxSize;
        Check(((delegate* unmanaged<IntPtr, uint*, int>)engines.Slot(6))(engines.Pointer, &maxSize));

        using var language = CreateLanguage(languageTag);
        IntPtr enginePointer;
        Check(((delegate* unmanaged<IntPtr, IntPtr, IntPtr*, int>)engines.Slot(9))(engines.Pointer, language.Pointer, &enginePointer));
        if (enginePointer == IntPtr.Zero)
        {
            throw new COMException($"No recognizer for {languageTag}.");
        }
        using var engine = new ComObject(enginePointer);
        using var bitmap = CreateBitmap(image, (int)maxSize);

        IntPtr operationPointer;
        Check(((delegate* unmanaged<IntPtr, IntPtr, IntPtr*, int>)engine.Slot(6))(engine.Pointer, bitmap.Pointer, &operationPointer));
        using var operation = new ComObject(operationPointer);
        Wait(operation, cancellation);

        using var result = operation.GetObject(8);
        using var lines = result.GetObject(6);
        var text = new string[lines.GetCount()];
        for (int i = 0; i < text.Length; i++)
        {
            using var line = lines.GetAt(i);
            text[i] = OcrText.CleanLine(line.GetString(7));
        }
        return string.Join(Environment.NewLine, text);
    }

    /// <summary>
    /// Copies the picture enlarged and with an empty margin. Ordinary screen text is below the size the recognizer
    /// reads best, and it finds nothing in very small pictures or right at the edge.
    /// </summary>
    private static ComObject CreateBitmap(BitmapSource image, int maxSize)
    {
        double enlarge = Math.Sqrt(MaxEnlargedPixels / ((double)image.PixelWidth * image.PixelHeight));
        double scale = Math.Min(Math.Clamp(enlarge, 1, MaxScale),
            (double)(maxSize - 2 * Margin - 1) / Math.Max(image.PixelWidth, image.PixelHeight));
        var scaled = new FormatConvertedBitmap(
            new TransformedBitmap(image, new ScaleTransform(scale, scale)), PixelFormats.Bgra32, null, 0);

        int width = scaled.PixelWidth + 2 * Margin;
        int height = scaled.PixelHeight + 2 * Margin;
        var pixels = new byte[width * height * 4];
        scaled.CopyPixels(new Int32Rect(0, 0, 1, 1), pixels, 4, 0);
        // The margin continues the colour of the top-left corner.
        MemoryMarshal.Cast<byte, uint>(pixels.AsSpan()).Fill(BitConverter.ToUInt32(pixels, 0));
        scaled.CopyPixels(new Int32Rect(0, 0, scaled.PixelWidth, scaled.PixelHeight), pixels, width * 4, (Margin * width + Margin) * 4);

        using var buffers = GetFactory("Windows.Security.Cryptography.CryptographicBuffer", IID_ICryptographicBufferStatics);
        IntPtr bufferPointer;
        fixed (byte* data = pixels)
        {
            Check(((delegate* unmanaged<IntPtr, uint, byte*, IntPtr*, int>)buffers.Slot(9))(
                buffers.Pointer, (uint)pixels.Length, data, &bufferPointer));
        }
        using var buffer = new ComObject(bufferPointer);

        using var bitmaps = GetFactory("Windows.Graphics.Imaging.SoftwareBitmap", IID_ISoftwareBitmapStatics);
        IntPtr bitmap;
        Check(((delegate* unmanaged<IntPtr, IntPtr, int, int, int, int, IntPtr*, int>)bitmaps.Slot(10))(
            bitmaps.Pointer, buffer.Pointer, BitmapPixelFormatBgra8, width, height, BitmapAlphaModeIgnore, &bitmap));
        return new ComObject(bitmap);
    }

    private static ComObject CreateLanguage(string tag)
    {
        using var factory = GetFactory("Windows.Globalization.Language", IID_ILanguageFactory);
        IntPtr name = CreateString(tag);
        try
        {
            IntPtr language;
            Check(((delegate* unmanaged<IntPtr, IntPtr, IntPtr*, int>)factory.Slot(6))(factory.Pointer, name, &language));
            return new ComObject(language);
        }
        finally
        {
            WindowsDeleteString(name);
        }
    }

    private static void Wait(ComObject operation, CancellationToken cancellation)
    {
        Check(Marshal.QueryInterface(operation.Pointer, in IID_IAsyncInfo, out IntPtr infoPointer));
        using var info = new ComObject(infoPointer);
        while (true)
        {
            int status = info.GetInt32(7);
            if (status == AsyncCompleted)
            {
                return;
            }
            if (status != AsyncStarted)
            {
                Check(info.GetInt32(8));
                throw new COMException("Text recognition was canceled.");
            }
            if (cancellation.WaitHandle.WaitOne(10))
            {
                Check(((delegate* unmanaged<IntPtr, int>)info.Slot(9))(info.Pointer));
                cancellation.ThrowIfCancellationRequested();
            }
        }
    }

    private static ComObject GetFactory(string className, Guid iid)
    {
        IntPtr name = CreateString(className);
        try
        {
            Check(RoGetActivationFactory(name, in iid, out IntPtr factory));
            return new ComObject(factory);
        }
        finally
        {
            WindowsDeleteString(name);
        }
    }

    private static IntPtr CreateString(string text)
    {
        Check(WindowsCreateString(text, text.Length, out IntPtr handle));
        return handle;
    }

    private static void Check(int hresult) => Marshal.ThrowExceptionForHR(hresult);

    /// <summary>Owns one reference to a WinRT interface.</summary>
    private readonly struct ComObject(IntPtr pointer) : IDisposable
    {
        public IntPtr Pointer { get; } = pointer;

        public void* Slot(int index) => (*(void***)Pointer)[index];

        public ComObject GetObject(int slot)
        {
            IntPtr value;
            Check(((delegate* unmanaged<IntPtr, IntPtr*, int>)Slot(slot))(Pointer, &value));
            return new ComObject(value);
        }

        public int GetInt32(int slot)
        {
            int value;
            Check(((delegate* unmanaged<IntPtr, int*, int>)Slot(slot))(Pointer, &value));
            return value;
        }

        public string GetString(int slot)
        {
            IntPtr value;
            Check(((delegate* unmanaged<IntPtr, IntPtr*, int>)Slot(slot))(Pointer, &value));
            try
            {
                char* text = WindowsGetStringRawBuffer(value, out uint length);
                return new string(text, 0, (int)length);
            }
            finally
            {
                WindowsDeleteString(value);
            }
        }

        // IVectorView<T>
        public int GetCount() => GetInt32(7);

        public ComObject GetAt(int index)
        {
            IntPtr value;
            Check(((delegate* unmanaged<IntPtr, uint, IntPtr*, int>)Slot(6))(Pointer, (uint)index, &value));
            return new ComObject(value);
        }

        public void Dispose()
        {
            if (Pointer != IntPtr.Zero)
            {
                Marshal.Release(Pointer);
            }
        }
    }

    [DllImport("combase.dll", ExactSpelling = true)]
    private static extern int RoGetActivationFactory(IntPtr className, in Guid iid, out IntPtr factory);

    [DllImport("combase.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int WindowsCreateString(string text, int length, out IntPtr handle);

    [DllImport("combase.dll", ExactSpelling = true)]
    private static extern int WindowsDeleteString(IntPtr handle);

    [DllImport("combase.dll", ExactSpelling = true)]
    private static extern char* WindowsGetStringRawBuffer(IntPtr handle, out uint length);
}
