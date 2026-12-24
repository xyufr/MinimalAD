using System.Diagnostics;
using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Reads what the PC is playing (WASAPI loopback) as 16-bit stereo; the microphone is not used. Follows the default
/// output device, for example when headphones are plugged in. Use it on one background thread.
/// The interfaces are called through their vtables; the slots follow mmdeviceapi.h and audioclient.h.
/// </summary>
internal sealed unsafe class SystemSound : IDisposable
{
    /// <param name="age">How long ago the first frame was played.</param>
    public delegate void PacketHandler(IntPtr data, int frames, TimeSpan age);

    private const uint CLSCTX_ALL = 23;
    private const uint LoopbackFlags = 0x00020000 // AUDCLNT_STREAMFLAGS_LOOPBACK
        | 0x80000000 | 0x08000000; // AUTOCONVERTPCM and SRC_DEFAULT_QUALITY: Windows converts to our format
    private const uint TimestampError = 4;
    private const uint SilentPacket = 2;
    /// <summary>Survives a slow disk or encoder without losing sound.</summary>
    private const long BufferTime = 2 * TimeSpan.TicksPerSecond;

    private static readonly Guid CLSID_MMDeviceEnumerator = new("BCDE0395-E52F-467C-8E3D-C4579291692E");
    private static readonly Guid IID_IMMDeviceEnumerator = new("A95664D2-9614-4F35-A746-DE8DB63617E6");
    private static readonly Guid IID_IAudioClient = new("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2");
    private static readonly Guid IID_IAudioCaptureClient = new("C8ADBD64-E71E-48A0-A4DE-185C395CD317");

    private IntPtr _devices;
    private IntPtr _client;
    private IntPtr _capture;
    private string? _deviceId;
    private long _nextCheck;

    public SystemSound() => FollowDefaultDevice();

    /// <summary>False when there is no output device or it cannot be recorded.</summary>
    public bool IsAvailable => _capture != IntPtr.Zero;

    /// <summary>Hands over everything that was played since the last call.</summary>
    public void Read(PacketHandler handle)
    {
        if (Stopwatch.GetTimestamp() >= _nextCheck)
        {
            FollowDefaultDevice();
        }
        while (_capture != IntPtr.Zero)
        {
            byte* data;
            uint frames, flags;
            ulong position, playedAt;
            int result = ((delegate* unmanaged<IntPtr, byte**, uint*, uint*, ulong*, ulong*, int>)Slot(_capture, 3))(
                _capture, &data, &frames, &flags, &position, &playedAt); // GetBuffer
            if (result < 0)
            {
                // The device was removed or its format changed; the next check opens the new one.
                Close();
                return;
            }
            if (result != 0 || frames == 0)
            {
                return; // AUDCLNT_S_BUFFER_EMPTY
            }
            // Silent packets need no copy: the gap is filled anyway.
            if ((flags & SilentPacket) == 0)
            {
                long now = (long)(Stopwatch.GetTimestamp() * ((double)TimeSpan.TicksPerSecond / Stopwatch.Frequency));
                long age = (flags & TimestampError) != 0 ? AudioTimeline.ToTicks(frames) : now - (long)playedAt;
                handle((IntPtr)data, (int)frames, TimeSpan.FromTicks(age));
            }
            ((delegate* unmanaged<IntPtr, uint, int>)Slot(_capture, 4))(_capture, frames); // ReleaseBuffer
        }
    }

    public void Dispose()
    {
        Close();
        Release(ref _devices);
    }

    /// <summary>Opens the default device if it is another one than before. Without a device the recording is silent.</summary>
    private void FollowDefaultDevice()
    {
        _nextCheck = Stopwatch.GetTimestamp() + Stopwatch.Frequency;
        IntPtr device = IntPtr.Zero;
        try
        {
            if (_devices == IntPtr.Zero)
            {
                Check(CoCreateInstance(in CLSID_MMDeviceEnumerator, IntPtr.Zero, CLSCTX_ALL, in IID_IMMDeviceEnumerator, out _devices));
            }
            Check(((delegate* unmanaged<IntPtr, int, int, IntPtr*, int>)Slot(_devices, 4))(_devices, 0, 0, &device)); // GetDefaultAudioEndpoint
            char* idText;
            Check(((delegate* unmanaged<IntPtr, char**, int>)Slot(device, 5))(device, &idText)); // GetId
            string id = new(idText);
            Marshal.FreeCoTaskMem((IntPtr)idText);
            if (id != _deviceId || !IsAvailable)
            {
                Close();
                Open(device);
                _deviceId = id;
            }
        }
        catch (COMException)
        {
            Close();
        }
        finally
        {
            Release(ref device);
        }
    }

    private void Open(IntPtr device)
    {
        Guid iid = IID_IAudioClient;
        IntPtr client;
        Check(((delegate* unmanaged<IntPtr, Guid*, uint, IntPtr, IntPtr*, int>)Slot(device, 3))(device, &iid, CLSCTX_ALL, IntPtr.Zero, &client)); // Activate
        _client = client;
        var format = new WAVEFORMATEX
        {
            wFormatTag = 1, // PCM
            nChannels = AudioTimeline.Channels,
            nSamplesPerSec = AudioTimeline.SampleRate,
            nAvgBytesPerSec = AudioTimeline.SampleRate * AudioTimeline.BytesPerFrame,
            nBlockAlign = AudioTimeline.BytesPerFrame,
            wBitsPerSample = 16
        };
        Check(((delegate* unmanaged<IntPtr, int, uint, long, long, WAVEFORMATEX*, Guid*, int>)Slot(_client, 3))(
            _client, 0, LoopbackFlags, BufferTime, 0, &format, null)); // Initialize, shared mode
        iid = IID_IAudioCaptureClient;
        IntPtr capture;
        Check(((delegate* unmanaged<IntPtr, Guid*, IntPtr*, int>)Slot(_client, 14))(_client, &iid, &capture)); // GetService
        _capture = capture;
        Check(((delegate* unmanaged<IntPtr, int>)Slot(_client, 10))(_client)); // Start
    }

    private void Close()
    {
        if (_client != IntPtr.Zero)
        {
            ((delegate* unmanaged<IntPtr, int>)Slot(_client, 11))(_client); // Stop
        }
        Release(ref _capture);
        Release(ref _client);
        _deviceId = null;
    }

    private static void* Slot(IntPtr instance, int index) => (*(void***)instance)[index];

    private static void Check(int hresult)
    {
        if (hresult < 0)
        {
            throw new COMException(null, hresult);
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

    [DllImport("ole32.dll", ExactSpelling = true)]
    private static extern int CoCreateInstance(in Guid clsid, IntPtr outer, uint context, in Guid iid, out IntPtr instance);

    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    private struct WAVEFORMATEX
    {
        public ushort wFormatTag;
        public ushort nChannels;
        public uint nSamplesPerSec;
        public uint nAvgBytesPerSec;
        public ushort nBlockAlign;
        public ushort wBitsPerSample;
        public ushort cbSize;
    }
}
