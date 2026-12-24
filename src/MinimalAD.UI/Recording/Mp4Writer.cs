using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Writes 32-bit BGR pictures and 16-bit stereo sound to an MP4 file (H.264 and AAC) with Media Foundation, which is part of Windows.
/// The interfaces are called through their vtables, like in WindowsOcr; the slots follow mfobjects.h and mfreadwrite.h.
/// Not thread-safe; use it on one background thread.
/// </summary>
internal sealed unsafe class Mp4Writer : IDisposable
{
    private const uint MF_VERSION = 0x00020070;
    private const uint MFSTARTUP_LITE = 1;
    private const uint InterlaceProgressive = 2;
    private const uint H264ProfileHigh = 100;
    /// <summary>160 kbit/s; the encoder only accepts a few fixed rates.</summary>
    private const uint AacBytesPerSecond = 20000;

    private static readonly Guid MF_MT_MAJOR_TYPE = new("48eba18e-f8c9-4687-bf11-0a74c9f96a8f");
    private static readonly Guid MF_MT_SUBTYPE = new("f7e34c9a-42e8-4714-b74b-cb29d72c35e5");
    private static readonly Guid MF_MT_AVG_BITRATE = new("20332624-fb0d-4d9e-bd0d-cbf6786c102e");
    private static readonly Guid MF_MT_INTERLACE_MODE = new("e2724bb8-e676-4806-b4b2-a8d6efb44ccd");
    private static readonly Guid MF_MT_FRAME_SIZE = new("1652c33d-d6b2-4012-b834-72030849a37d");
    private static readonly Guid MF_MT_FRAME_RATE = new("c459a2e8-3d2c-4e44-b132-fee5156c7bb0");
    private static readonly Guid MF_MT_PIXEL_ASPECT_RATIO = new("c6376a1e-8d0a-4027-be45-6d9a0ad39bb6");
    private static readonly Guid MF_MT_DEFAULT_STRIDE = new("644b4e48-1e02-4516-b0eb-c01ca9d49ac6");
    private static readonly Guid MF_MT_MPEG2_PROFILE = new("ad76a80b-2d5c-4e0b-b375-64e520137036");
    private static readonly Guid MF_MT_YUV_MATRIX = new("3e23d450-2c75-4d25-a00e-b91670d12327");
    private static readonly Guid MF_MT_VIDEO_PRIMARIES = new("dbfbe4d7-0740-4ee0-8192-850ab0e21935");
    private static readonly Guid MF_MT_TRANSFER_FUNCTION = new("5fb0fce9-be5c-4935-a811-ec838f8eed93");
    private static readonly Guid MF_MT_VIDEO_NOMINAL_RANGE = new("c21b8ee5-b956-4071-8daf-325edf5cab11");
    private static readonly Guid MF_MT_AUDIO_NUM_CHANNELS = new("37e48bf5-645e-4c5b-89de-ada9e29b696a");
    private static readonly Guid MF_MT_AUDIO_SAMPLES_PER_SECOND = new("5faeeae7-0290-4c31-9e8a-c534f68d9dba");
    private static readonly Guid MF_MT_AUDIO_AVG_BYTES_PER_SECOND = new("1aab75c8-cfef-451c-ab95-ac034b8e1731");
    private static readonly Guid MF_MT_AUDIO_BLOCK_ALIGNMENT = new("322de230-9eeb-43bd-ab7a-ff412251541d");
    private static readonly Guid MF_MT_AUDIO_BITS_PER_SAMPLE = new("f2deb57f-40fa-4764-aa33-ed4f2d1ff669");
    private static readonly Guid MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS = new("a634a91c-822b-41b9-a494-4de4643612b0");
    private static readonly Guid MFMediaType_Video = new("73646976-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFVideoFormat_H264 = new("34363248-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFVideoFormat_RGB32 = new("00000016-0000-0010-8000-00aa00389b71");

    private static readonly Guid MFMediaType_Audio = new("73647561-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFAudioFormat_AAC = new("00001610-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFAudioFormat_PCM = new("00000001-0000-0010-8000-00aa00389b71");

    private readonly int _frameBytes;
    private IntPtr _writer;
    private uint _video;
    private uint _audio;
    private bool _started;

    public Mp4Writer(string path, VideoFormat format)
    {
        _frameBytes = format.Width * format.Height * 4;
        Check(MFStartup(MF_VERSION, MFSTARTUP_LITE));
        _started = true;
        try
        {
            try
            {
                Open(path, format, hardware: true);
            }
            catch (COMException)
            {
                // Some graphics drivers refuse certain sizes or are out of encoder sessions.
                Release(ref _writer);
                Open(path, format, hardware: false);
            }
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    /// <param name="pixels">Rows from top to bottom without padding.</param>
    /// <param name="time">Position in the video, in units of 100 ns.</param>
    public void WritePicture(IntPtr pixels, long time, long duration) => Write(_video, pixels, _frameBytes, time, duration);

    /// <param name="data">Null for silence.</param>
    /// <param name="position">In audio frames; each call has to continue where the last one ended.</param>
    public void WriteSound(IntPtr data, long position, int frames)
    {
        long time = AudioTimeline.ToTicks(position);
        Write(_audio, data, frames * AudioTimeline.BytesPerFrame, time, AudioTimeline.ToTicks(position + frames) - time);
    }

    private void Write(uint stream, IntPtr source, int length, long time, long duration)
    {
        IntPtr buffer = IntPtr.Zero, sample = IntPtr.Zero;
        try
        {
            Check(MFCreateMemoryBuffer((uint)length, out buffer));
            byte* data;
            Check(((delegate* unmanaged<IntPtr, byte**, uint*, uint*, int>)Slot(buffer, 3))(buffer, &data, null, null)); // Lock
            if (source == IntPtr.Zero)
            {
                new Span<byte>(data, length).Clear();
            }
            else
            {
                Buffer.MemoryCopy((void*)source, data, length, length);
            }
            Check(((delegate* unmanaged<IntPtr, int>)Slot(buffer, 4))(buffer)); // Unlock
            Check(((delegate* unmanaged<IntPtr, uint, int>)Slot(buffer, 6))(buffer, (uint)length)); // SetCurrentLength

            Check(MFCreateSample(out sample));
            Check(((delegate* unmanaged<IntPtr, long, int>)Slot(sample, 36))(sample, time)); // SetSampleTime
            Check(((delegate* unmanaged<IntPtr, long, int>)Slot(sample, 38))(sample, duration)); // SetSampleDuration
            Check(((delegate* unmanaged<IntPtr, IntPtr, int>)Slot(sample, 42))(sample, buffer)); // AddBuffer
            Check(((delegate* unmanaged<IntPtr, uint, IntPtr, int>)Slot(_writer, 6))(_writer, stream, sample)); // WriteSample
        }
        finally
        {
            Release(ref sample);
            Release(ref buffer);
        }
    }

    /// <summary>Writes the index of the file; without it no player can open the video.</summary>
    public void Complete() => Check(((delegate* unmanaged<IntPtr, int>)Slot(_writer, 11))(_writer)); // Finalize

    public void Dispose()
    {
        Release(ref _writer);
        if (_started)
        {
            _started = false;
            MFShutdown();
        }
    }

    private void Open(string path, VideoFormat format, bool hardware)
    {
        IntPtr attributes = IntPtr.Zero, output = IntPtr.Zero, input = IntPtr.Zero;
        try
        {
            Check(MFCreateAttributes(out attributes, 1));
            SetUInt32(attributes, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware ? 1u : 0u);
            Check(MFCreateSinkWriterFromURL(path, IntPtr.Zero, attributes, out _writer));

            output = CreateVideoType(MFVideoFormat_H264, format);
            SetUInt32(output, MF_MT_AVG_BITRATE, (uint)format.BitRate);
            SetUInt32(output, MF_MT_MPEG2_PROFILE, H264ProfileHigh);
            // Without these, players guess the colors from the size and show small videos slightly off.
            SetUInt32(output, MF_MT_YUV_MATRIX, 1); // BT.709
            SetUInt32(output, MF_MT_VIDEO_PRIMARIES, 2); // BT.709
            SetUInt32(output, MF_MT_TRANSFER_FUNCTION, 5); // BT.709
            SetUInt32(output, MF_MT_VIDEO_NOMINAL_RANGE, 2); // 16-235
            _video = AddStream(output);

            input = CreateVideoType(MFVideoFormat_RGB32, format);
            // Positive: the first row is the top one. RGB is bottom-up by default.
            SetUInt32(input, MF_MT_DEFAULT_STRIDE, (uint)(format.Width * 4));
            SetInputType(_video, input);

            Release(ref output);
            Release(ref input);
            output = CreateAudioType(MFAudioFormat_AAC, AacBytesPerSecond);
            _audio = AddStream(output);
            input = CreateAudioType(MFAudioFormat_PCM, AudioTimeline.SampleRate * AudioTimeline.BytesPerFrame);
            SetUInt32(input, MF_MT_AUDIO_BLOCK_ALIGNMENT, AudioTimeline.BytesPerFrame);
            SetInputType(_audio, input);
            Check(((delegate* unmanaged<IntPtr, int>)Slot(_writer, 5))(_writer)); // BeginWriting
        }
        finally
        {
            Release(ref input);
            Release(ref output);
            Release(ref attributes);
        }
    }

    private uint AddStream(IntPtr type)
    {
        uint stream;
        Check(((delegate* unmanaged<IntPtr, IntPtr, uint*, int>)Slot(_writer, 3))(_writer, type, &stream));
        return stream;
    }

    private void SetInputType(uint stream, IntPtr type) =>
        Check(((delegate* unmanaged<IntPtr, uint, IntPtr, IntPtr, int>)Slot(_writer, 4))(_writer, stream, type, IntPtr.Zero));

    private static IntPtr CreateAudioType(Guid subtype, uint bytesPerSecond)
    {
        Check(MFCreateMediaType(out IntPtr type));
        try
        {
            SetGuid(type, MF_MT_MAJOR_TYPE, MFMediaType_Audio);
            SetGuid(type, MF_MT_SUBTYPE, subtype);
            SetUInt32(type, MF_MT_AUDIO_NUM_CHANNELS, AudioTimeline.Channels);
            SetUInt32(type, MF_MT_AUDIO_SAMPLES_PER_SECOND, AudioTimeline.SampleRate);
            SetUInt32(type, MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
            SetUInt32(type, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytesPerSecond);
            return type;
        }
        catch
        {
            Release(ref type);
            throw;
        }
    }

    private static IntPtr CreateVideoType(Guid subtype, VideoFormat format)
    {
        Check(MFCreateMediaType(out IntPtr type));
        try
        {
            SetGuid(type, MF_MT_MAJOR_TYPE, MFMediaType_Video);
            SetGuid(type, MF_MT_SUBTYPE, subtype);
            SetUInt32(type, MF_MT_INTERLACE_MODE, InterlaceProgressive);
            SetPair(type, MF_MT_FRAME_SIZE, (uint)format.Width, (uint)format.Height);
            SetPair(type, MF_MT_FRAME_RATE, VideoFormat.FrameRate, 1);
            SetPair(type, MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
            return type;
        }
        catch
        {
            Release(ref type);
            throw;
        }
    }

    // ── IMFAttributes ───────────────────────────────────────────────────────────

    private static void SetUInt32(IntPtr attributes, Guid key, uint value) =>
        Check(((delegate* unmanaged<IntPtr, Guid*, uint, int>)Slot(attributes, 21))(attributes, &key, value));

    private static void SetPair(IntPtr attributes, Guid key, uint high, uint low) =>
        Check(((delegate* unmanaged<IntPtr, Guid*, ulong, int>)Slot(attributes, 22))(attributes, &key, ((ulong)high << 32) | low));

    private static void SetGuid(IntPtr attributes, Guid key, Guid value) =>
        Check(((delegate* unmanaged<IntPtr, Guid*, Guid*, int>)Slot(attributes, 24))(attributes, &key, &value));

    private static void* Slot(IntPtr instance, int index) => (*(void***)instance)[index];

    // The IErrorInfo argument keeps a stale COM error of this thread out of the message, and the general
    // exception type makes every failure a COMException.
    private static void Check(int hresult)
    {
        if (hresult < 0)
        {
            string message = Marshal.GetExceptionForHR(hresult, new IntPtr(-1))?.Message ?? string.Empty;
            throw new COMException(message, hresult);
        }
    }

    private static void Release(ref IntPtr instance)
    {
        if (instance != IntPtr.Zero)
        {
            Marshal.Release(instance);
            instance = IntPtr.Zero;
        }
    }

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFStartup(uint version, uint flags);

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFShutdown();

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFCreateAttributes(out IntPtr attributes, uint initialSize);

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFCreateMediaType(out IntPtr type);

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFCreateMemoryBuffer(uint maxLength, out IntPtr buffer);

    [DllImport("mfplat.dll", ExactSpelling = true)]
    private static extern int MFCreateSample(out IntPtr sample);

    [DllImport("mfreadwrite.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int MFCreateSinkWriterFromURL(string url, IntPtr byteStream, IntPtr attributes, out IntPtr writer);
}
