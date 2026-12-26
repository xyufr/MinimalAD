use std::time::Duration;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;
pub const AUDIO_BITS: u16 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSyncAction {
    pub silence_frames: u64,
    pub skip_frames: u64,
}

/// Synchronizes 48 kHz stereo WASAPI loopback audio packets to the video wall clock
/// (exact C# `AudioTimeline` tolerance: 40 ms jitter tolerance, 200 ms max delay).
pub struct AudioTimeline {
    sample_rate: u64,
    written_frames: u64,
}

impl AudioTimeline {
    const TOLERANCE_MS: u64 = 40;
    const MAX_DELAY_MS: u64 = 200;

    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as u64,
            written_frames: 0,
        }
    }

    pub fn written_frames(&self) -> u64 {
        self.written_frames
    }

    pub fn add_packet(&mut self, packet_start: Duration, frames: u64) -> AudioSyncAction {
        let target_frame = (packet_start.as_secs_f64() * self.sample_rate as f64).round() as u64;
        let tol_frames = (self.sample_rate * Self::TOLERANCE_MS) / 1000;

        if target_frame > self.written_frames + tol_frames {
            let silence = target_frame - self.written_frames;
            self.written_frames += silence + frames;
            AudioSyncAction {
                silence_frames: silence,
                skip_frames: 0,
            }
        } else if self.written_frames > target_frame + tol_frames {
            let late = self.written_frames - target_frame;
            let skip = late.min(frames);
            self.written_frames += frames - skip;
            AudioSyncAction {
                silence_frames: 0,
                skip_frames: skip,
            }
        } else {
            self.written_frames += frames;
            AudioSyncAction {
                silence_frames: 0,
                skip_frames: 0,
            }
        }
    }

    pub fn fill_gap(&mut self, now: Duration) -> u64 {
        let now_frames = (now.as_secs_f64() * self.sample_rate as f64).round() as u64;
        let max_delay = (self.sample_rate * Self::MAX_DELAY_MS) / 1000;
        if now_frames > self.written_frames + max_delay {
            let silence = now_frames - max_delay - self.written_frames;
            self.written_frames += silence;
            silence
        } else {
            0
        }
    }

    pub fn fill_to(&mut self, end: Duration) -> u64 {
        let end_frames = (end.as_secs_f64() * self.sample_rate as f64).round() as u64;
        if end_frames > self.written_frames {
            let silence = end_frames - self.written_frames;
            self.written_frames += silence;
            silence
        } else {
            0
        }
    }
}

/// Native WASAPI Loopback system audio capturer (48 kHz 16-bit stereo PCM, no microphone).
pub struct WasapiLoopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl WasapiLoopback {
    pub fn start() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("No default audio render device: {e}"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("IAudioClient activate failed: {e}"))?;

            let wfx = WAVEFORMATEX {
                wFormatTag: 1, // WAVE_FORMAT_PCM
                nChannels: AUDIO_CHANNELS,
                nSamplesPerSec: AUDIO_SAMPLE_RATE,
                nAvgBytesPerSec: AUDIO_SAMPLE_RATE * (AUDIO_CHANNELS as u32) * 2,
                nBlockAlign: AUDIO_CHANNELS * 2,
                wBitsPerSample: AUDIO_BITS,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    20_000_000, // 2s buffer in 100ns units
                    0,
                    &wfx,
                    None,
                )
                .map_err(|e| format!("IAudioClient::Initialize failed: {e}"))?;
            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("IAudioCaptureClient failed: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start failed: {e}"))?;
            Ok(Self { client, capture })
        }
    }

    /// Drains all available PCM frames into `out` (4 bytes per stereo 16-bit frame).
    pub fn drain_pcm(&self, out: &mut Vec<u8>) -> u32 {
        let mut total_frames = 0u32;
        unsafe {
            loop {
                let Ok(pkt_len) = self.capture.GetNextPacketSize() else {
                    break;
                };
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if self
                    .capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let byte_len = (num_frames as usize) * 4;
                if (flags & 0x2) != 0 || data_ptr.is_null() {
                    // AUDCLNT_BUFFERFLAGS_SILENT
                    out.resize(out.len() + byte_len, 0);
                } else {
                    let slice = std::slice::from_raw_parts(data_ptr, byte_len);
                    out.extend_from_slice(slice);
                }
                let _ = self.capture.ReleaseBuffer(num_frames);
                total_frames += num_frames;
            }
        }
        total_frames
    }
}

impl Drop for WasapiLoopback {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_timeline_handles_jitter_gaps_and_late_packets() {
        let mut tl = AudioTimeline::new(48_000);
        // Small jitter within 40ms joins seamlessly
        assert_eq!(
            tl.add_packet(Duration::from_millis(10), 480),
            AudioSyncAction {
                silence_frames: 0,
                skip_frames: 0
            }
        );
        // 1s gap inserts silence
        let act = tl.add_packet(Duration::from_millis(1010), 480);
        assert!(act.silence_frames > 40_000);
        assert_eq!(act.skip_frames, 0);

        // Late packet gets trimmed
        let late = tl.add_packet(Duration::from_millis(900), 480);
        assert_eq!(late.silence_frames, 0);
        assert_eq!(late.skip_frames, 480);

        // Fill gap respects 200ms delay buffer
        assert!(tl.fill_gap(Duration::from_millis(2000)) > 0);
    }
}
