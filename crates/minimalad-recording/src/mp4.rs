use crate::audio::{AUDIO_BITS, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use crate::format::VideoFormat;
use minimalad_win32::to_wide;
use std::path::Path;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter, MF_API_VERSION,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio,
    MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32,
};
use windows_core::PCWSTR;

#[derive(Debug, Clone, Default)]
pub struct Mp4EncoderStats {
    pub hardware_accelerated: bool,
    pub video_frames_written: u64,
    pub video_frames_dropped: u64,
    pub audio_samples_written: u64,
}

/// Native Windows Media Foundation H.264 + AAC MP4 sink writer.
/// Prioritizes hardware encoders (Intel Quick Sync / NVIDIA NVENC / AMD VCE) via
/// `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`, automatically falling back to software.
pub struct Mp4SinkWriter {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    format: VideoFormat,
    stats: Mp4EncoderStats,
    finalized: bool,
}

impl Mp4SinkWriter {
    pub fn create(path: &Path, format: VideoFormat, with_audio: bool) -> Result<Self, String> {
        unsafe {
            MFStartup(MF_API_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup failed: {e}"))?;
        }

        // Try hardware-accelerated Media Foundation pipeline first, then software fallback
        match Self::init_writer(path, format, with_audio, true) {
            Ok(w) => Ok(w),
            Err(_) => Self::init_writer(path, format, with_audio, false),
        }
    }

    fn init_writer(
        path: &Path,
        format: VideoFormat,
        with_audio: bool,
        use_hardware: bool,
    ) -> Result<Self, String> {
        let wide = to_wide(&path.to_string_lossy());
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|e| e.to_string())?;
            let attrs = attrs.ok_or("MFCreateAttributes null")?;
            let _ = attrs.SetUINT32(
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                if use_hardware { 1 } else { 0 },
            );

            let writer = MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs)
                .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {e}"))?;

            // Output video: H.264 High Profile
            let out_v: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
            out_v
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            out_v
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| e.to_string())?;
            out_v
                .SetUINT32(&MF_MT_AVG_BITRATE, format.bitrate_bps)
                .map_err(|e| e.to_string())?;
            out_v
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| e.to_string())?; // Progressive
            out_v
                .SetUINT32(&MF_MT_MPEG2_PROFILE, 100)
                .map_err(|e| e.to_string())?; // High Profile
            out_v
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(format.width, format.height))
                .map_err(|e| e.to_string())?;
            out_v
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(format.fps, 1))
                .map_err(|e| e.to_string())?;
            out_v
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| e.to_string())?;
            let video_stream = writer.AddStream(&out_v).map_err(|e| e.to_string())?;

            // Input video: top-down RGB32 (BGRA)
            let in_v: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
            in_v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            in_v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| e.to_string())?;
            in_v.SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| e.to_string())?;
            in_v.SetUINT32(&MF_MT_DEFAULT_STRIDE, format.width * 4)
                .map_err(|e| e.to_string())?;
            in_v.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(format.width, format.height))
                .map_err(|e| e.to_string())?;
            in_v.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(format.fps, 1))
                .map_err(|e| e.to_string())?;
            in_v.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| e.to_string())?;
            writer
                .SetInputMediaType(video_stream, &in_v, None)
                .map_err(|e| e.to_string())?;

            // Optional Audio: AAC 160 kbps from 48 kHz 16-bit stereo PCM
            let audio_stream = if with_audio {
                let out_a: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
                out_a
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| e.to_string())?;
                out_a
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                    .map_err(|e| e.to_string())?;
                out_a
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS as u32)
                    .map_err(|e| e.to_string())?;
                out_a
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                    .map_err(|e| e.to_string())?;
                out_a
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                    .map_err(|e| e.to_string())?;
                out_a
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 20_000)
                    .map_err(|e| e.to_string())?;
                let a_idx = writer.AddStream(&out_a).map_err(|e| e.to_string())?;

                let in_a: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
                in_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| e.to_string())?;
                in_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                    .map_err(|e| e.to_string())?;
                in_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, AUDIO_BITS as u32)
                    .map_err(|e| e.to_string())?;
                in_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                    .map_err(|e| e.to_string())?;
                in_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)
                    .map_err(|e| e.to_string())?;
                writer
                    .SetInputMediaType(a_idx, &in_a, None)
                    .map_err(|e| e.to_string())?;
                Some(a_idx)
            } else {
                None
            };

            writer
                .BeginWriting()
                .map_err(|e| format!("BeginWriting failed: {e}"))?;
            Ok(Self {
                writer,
                video_stream,
                audio_stream,
                format,
                stats: Mp4EncoderStats {
                    hardware_accelerated: use_hardware,
                    ..Default::default()
                },
                finalized: false,
            })
        }
    }

    pub fn stats(&self) -> &Mp4EncoderStats {
        &self.stats
    }

    pub fn write_video_frame(
        &mut self,
        bgra: &[u8],
        timestamp_100ns: i64,
        duration_100ns: i64,
    ) -> Result<(), String> {
        let expected = (self.format.width * self.format.height * 4) as usize;
        if bgra.len() < expected {
            self.stats.video_frames_dropped += 1;
            return Err("Frame buffer smaller than format".into());
        }
        unsafe {
            let buf: IMFMediaBuffer =
                MFCreateMemoryBuffer(expected as u32).map_err(|e| e.to_string())?;
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None).map_err(|e| e.to_string())?;
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr, expected);
            buf.Unlock().map_err(|e| e.to_string())?;
            buf.SetCurrentLength(expected as u32)
                .map_err(|e| e.to_string())?;

            let sample: IMFSample = MFCreateSample().map_err(|e| e.to_string())?;
            sample.AddBuffer(&buf).map_err(|e| e.to_string())?;
            sample
                .SetSampleTime(timestamp_100ns)
                .map_err(|e| e.to_string())?;
            sample
                .SetSampleDuration(duration_100ns)
                .map_err(|e| e.to_string())?;

            self.writer
                .WriteSample(self.video_stream, &sample)
                .map_err(|e| e.to_string())?;
        }
        self.stats.video_frames_written += 1;
        Ok(())
    }

    pub fn write_audio_pcm(
        &mut self,
        pcm: &[u8],
        timestamp_100ns: i64,
        duration_100ns: i64,
    ) -> Result<(), String> {
        let Some(stream) = self.audio_stream else {
            return Ok(());
        };
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let buf: IMFMediaBuffer =
                MFCreateMemoryBuffer(pcm.len() as u32).map_err(|e| e.to_string())?;
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None).map_err(|e| e.to_string())?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
            buf.Unlock().map_err(|e| e.to_string())?;
            buf.SetCurrentLength(pcm.len() as u32)
                .map_err(|e| e.to_string())?;

            let sample: IMFSample = MFCreateSample().map_err(|e| e.to_string())?;
            sample.AddBuffer(&buf).map_err(|e| e.to_string())?;
            sample
                .SetSampleTime(timestamp_100ns)
                .map_err(|e| e.to_string())?;
            sample
                .SetSampleDuration(duration_100ns)
                .map_err(|e| e.to_string())?;

            self.writer
                .WriteSample(stream, &sample)
                .map_err(|e| e.to_string())?;
        }
        self.stats.audio_samples_written += 1;
        Ok(())
    }

    pub fn finalize(mut self) -> Result<Mp4EncoderStats, String> {
        self.finalized = true;
        unsafe {
            self.writer
                .Finalize()
                .map_err(|e| format!("MP4 Finalize failed: {e}"))?;
        }
        Ok(self.stats.clone())
    }
}

impl Drop for Mp4SinkWriter {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}
