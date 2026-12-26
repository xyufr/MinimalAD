//! Reads what the PC is playing (WASAPI loopback) as 16-bit stereo; the microphone is not used. Follows the default
//! output device, for example when headphones are plugged in.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Result;

use crate::audio_timeline::{BYTES_PER_FRAME, CHANNELS, SAMPLE_RATE, to_ticks};

/// Survives a slow disk or encoder without losing sound. In units of 100 ns.
const BUFFER_TIME: i64 = 2 * 10_000_000;

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    device: Vec<u16>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: plain call on a valid object.
        let _ = unsafe { self.client.Stop() };
    }
}

/// Use it on one thread with COM.
pub(crate) struct SystemSound {
    devices: Option<IMMDeviceEnumerator>,
    stream: Option<Stream>,
    next_check: Instant,
}

impl SystemSound {
    pub fn new() -> Self {
        let mut sound = Self { devices: None, stream: None, next_check: Instant::now() };
        sound.follow_default_device();
        sound
    }

    /// False when there is no output device or it cannot be recorded.
    pub fn is_available(&self) -> bool {
        self.stream.is_some()
    }

    /// Hands over everything that was played since the last call: the samples and how long ago the first one was played.
    pub fn read(&mut self, mut handle: impl FnMut(&[u8], Duration)) {
        if Instant::now() >= self.next_check {
            self.follow_default_device();
        }
        while let Some(stream) = &self.stream {
            let (mut data, mut frames, mut flags, mut played_at) = (std::ptr::null_mut(), 0, 0, 0);
            // SAFETY: the outputs are valid. The packet is only used until it is given back.
            let result = unsafe {
                stream.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut played_at)).map(|()| {
                    // Silent packets need no copy: the gap is filled anyway.
                    if frames > 0 && !data.is_null() && flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                        let age = if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                            to_ticks(i64::from(frames))
                        } else {
                            now_in_ticks() - played_at as i64
                        };
                        let samples = std::slice::from_raw_parts(data, frames as usize * BYTES_PER_FRAME);
                        handle(samples, Duration::from_nanos(age.max(0) as u64 * 100));
                    }
                    if frames > 0 {
                        let _ = stream.capture.ReleaseBuffer(frames);
                    }
                })
            };
            match result {
                Ok(()) if frames > 0 => {}
                Ok(()) => return,
                Err(_) => {
                    // The device was removed or its format changed; the next check opens the new one.
                    self.stream = None;
                }
            }
        }
    }

    /// Opens the default device if it is another one than before. Without a device the recording is silent.
    fn follow_default_device(&mut self) {
        self.next_check = Instant::now() + Duration::from_secs(1);
        if self.open_default_device().is_err() {
            self.stream = None;
        }
    }

    fn open_default_device(&mut self) -> Result<()> {
        // SAFETY: COM is initialized on this thread, all outputs are valid, and the text is freed once after the copy.
        unsafe {
            if self.devices.is_none() {
                self.devices = Some(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?);
            }
            let Some(devices) = &self.devices else { return Ok(()) };
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let text = device.GetId()?;
            let id = text.as_wide().to_vec();
            CoTaskMemFree(Some(text.0 as *const _));
            if self.stream.as_ref().is_some_and(|s| s.device == id) {
                return Ok(());
            }
            self.stream = None;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: CHANNELS as u16,
                nSamplesPerSec: SAMPLE_RATE as u32,
                nAvgBytesPerSec: SAMPLE_RATE as u32 * BYTES_PER_FRAME as u32,
                nBlockAlign: BYTES_PER_FRAME as u16,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            // Windows converts to our format.
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_TIME, 0, &format, None)?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            self.stream = Some(Stream { client, capture, device: id });
        }
        Ok(())
    }
}

/// The clock that WASAPI uses for its packets.
fn now_in_ticks() -> i64 {
    let (mut counter, mut frequency) = (0, 0);
    // SAFETY: both outputs are valid.
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (i128::from(counter) * 10_000_000 / i128::from(frequency.max(1))) as i64
}
