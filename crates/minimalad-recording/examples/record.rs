//! Records the screen for a few seconds, checks the file and measures what the recording costs.
//! The file is deleted afterwards; its pictures are counted but never shown.
//!
//! `record [seconds] [full|1080p|WIDTHxHEIGHT] [60] [software] [muted] [lens] [beyond] [pause] [cancel] [tone] [settle] [cycles=N]`
//! `record check=<file>` only checks a video.
//!
//! `tone` plays a very quiet tone and looks for it in the file. `settle` waits until the drivers have freed their memory.

use std::time::{Duration, Instant};

use minimalad_recording::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::*;
use windows::core::{PCWSTR, Result};

struct Usage {
    private: f64,
    working_set: f64,
    handles: u32,
    gdi: u32,
    user: u32,
    threads_time: Duration,
}

fn usage() -> Usage {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let mut handles = 0;
    let mut times = [Default::default(); 4];
    // SAFETY: all outputs are valid, and the structure is passed with its size.
    unsafe {
        let process = GetCurrentProcess();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let _ = GetProcessMemoryInfo(process, (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(), size);
        let _ = GetProcessHandleCount(process, &mut handles);
        let [created, exited, kernel, user] = &mut times;
        let _ = GetProcessTimes(process, created, exited, kernel, user);
        let ticks =
            |t: windows::Win32::Foundation::FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Usage {
            private: memory.PrivateUsage as f64 / 1048576.0,
            working_set: memory.WorkingSetSize as f64 / 1048576.0,
            handles,
            gdi: GetGuiResources(process, GR_GDIOBJECTS),
            user: GetGuiResources(process, GR_USEROBJECTS),
            threads_time: Duration::from_nanos((ticks(times[2]) + ticks(times[3])) * 100),
        }
    }
}

fn show(name: &str) {
    let u = usage();
    println!(
        "{name:<10} private {:.1} MB, working set {:.1} MB, handles {}, GDI {}, USER {}",
        u.private, u.working_set, u.handles, u.gdi, u.user
    );
}

/// Number of samples, end of the last one, and the largest distance between two, in seconds.
fn read_stream(reader: &IMFSourceReader, stream: u32) -> Result<(u32, f64, f64)> {
    let (mut count, mut end, mut last, mut gap) = (0, 0, 0, 0);
    loop {
        let (mut flags, mut time, mut sample) = (0, 0, None);
        // SAFETY: all outputs are valid.
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))? };
        if let Some(sample) = sample {
            count += 1;
            gap = gap.max(time - last);
            last = time;
            // SAFETY: plain call.
            end = time + unsafe { sample.GetSampleDuration() }.unwrap_or(0);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok((count, end as f64 / 1e7, gap as f64 / 1e7));
        }
    }
}

fn check(path: &std::path::Path) -> Result<()> {
    let name = minimalad_win32::wide(path);
    // SAFETY: plain calls on valid objects; the name lives during the call.
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        {
            let reader = MFCreateSourceReaderFromURL(PCWSTR(name.as_ptr()), None)?;
            let (video, audio) =
                (MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32);
            let format = reader.GetNativeMediaType(video, 0)?;
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let is_h264 = format.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_H264;
            // The first picture must also be decodable.
            let decoded = MFCreateMediaType()?;
            decoded.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            decoded.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(video, None, &decoded)?;
            let (pictures, video_end, gap) = read_stream(&reader, video)?;
            println!(
                "file       video {}x{} H.264 {is_h264}, {pictures} pictures decoded, {video_end:.3} s, largest step {:.1} ms",
                size >> 32,
                size & 0xFFFF_FFFF,
                gap * 1000.0
            );
            let format = reader.GetNativeMediaType(audio, 0)?;
            let is_aac = format.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_AAC;
            let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
            let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
            let (packets, audio_end, _) = read_stream(&reader, audio)?;
            println!(
                "file       audio AAC {is_aac}, {rate} Hz, {channels} channels, {packets} packets, {audio_end:.3} s"
            );
        }
        MFShutdown()
    }
}

/// Plays one second of a very quiet tone (-50 dB) and returns the times in the video between which it started.
fn play_tone(recorder: &Recorder) -> Result<(Duration, Duration)> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    // SAFETY: the buffer has the requested number of frames with two samples each, and all outputs are valid.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 192_000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 12_000_000, 0, &format, None)?;
        let render: IAudioRenderClient = client.GetService()?;
        let data = render.GetBuffer(48000)?.cast::<i16>();
        for i in 0..48000 {
            let value = (f64::from(i) * 1000.0 * std::f64::consts::TAU / 48000.0).sin() * 100.0;
            data.add(i as usize * 2).write(value as i16);
            data.add(i as usize * 2 + 1).write(value as i16);
        }
        render.ReleaseBuffer(48000, 0)?;
        let before = recorder.elapsed();
        client.Start()?;
        let after = recorder.elapsed();
        std::thread::sleep(Duration::from_millis(1100));
        client.Stop()?;
        Ok((before, after))
    }
}

/// When the sound in the file first becomes louder than half of the tone, in seconds.
fn find_tone(path: &std::path::Path) -> Result<Option<f64>> {
    let name = minimalad_win32::wide(path);
    let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    // SAFETY: plain calls; the buffer is only read while it is locked, within its length.
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let reader = MFCreateSourceReaderFromURL(PCWSTR(name.as_ptr()), None)?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(audio, None, &pcm)?;
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            reader.ReadSample(audio, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length))?;
                let samples = std::slice::from_raw_parts(data.cast::<i16>(), length as usize / 2);
                let found = samples.iter().position(|s| s.unsigned_abs() > 50);
                buffer.Unlock()?;
                if let Some(i) = found {
                    return Ok(Some(time as f64 / 1e7 + (i / 2) as f64 / 48000.0));
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(path) = arguments.iter().find_map(|a| a.strip_prefix("check=")) {
        let _com = minimalad_win32::shell::ComApartment::new(minimalad_win32::shell::COINIT_MULTITHREADED);
        check(std::path::Path::new(path)).expect("read the video");
        return;
    }
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let seconds = arguments.iter().find_map(|a| a.parse::<f64>().ok().filter(|n| *n != 60.0)).unwrap_or(5.0);
    let cycles = arguments.iter().find_map(|a| a.strip_prefix("cycles=")?.parse::<u32>().ok()).unwrap_or(1);
    let monitor = *monitors().first().expect("a monitor");
    let size =
        arguments.iter().find_map(|a| a.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))));
    let area = match size {
        Some((width, height)) => PixelRect::new(monitor.bounds.x + 101, monitor.bounds.y + 51, width, height),
        None if has("full") => monitor.bounds,
        None => PixelRect::new(monitor.bounds.x, monitor.bounds.y, 1920, 1080),
    };
    let area = if has("beyond") { area.moved(-400, -300) } else { area };
    // For the reader that checks the file.
    let _com = minimalad_win32::shell::ComApartment::new(minimalad_win32::shell::COINIT_MULTITHREADED);
    show("before");
    for cycle in 0..cycles {
        let path = std::env::temp_dir().join(format!("minimalad-record-{}-{cycle}.mp4", std::process::id()));
        let mut options = RecordingOptions::new(area, path.clone());
        options.frame_rate = if has("60") { FrameRate::Fps60 } else { FrameRate::Fps30 };
        options.sound = !has("muted");
        options.mouse_effect = if has("lens") { MouseEffect::Lens } else { MouseEffect::Colors };
        if has("software") {
            options.encoder = EncoderChoice::Software;
        }
        let called = Instant::now();
        let recorder = Recorder::start(options).expect("start");
        while recorder.stats().frames_written == 0 && !recorder.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let start_time = called.elapsed();
        let (before, begin) = (usage(), Instant::now());
        let tone = has("tone").then(|| {
            std::thread::sleep(Duration::from_millis(700));
            play_tone(&recorder)
        });
        if has("pause") {
            std::thread::sleep(Duration::from_secs_f64(seconds / 2.0));
            recorder.pause();
            std::thread::sleep(Duration::from_secs(2));
            recorder.resume();
            std::thread::sleep(Duration::from_secs_f64(seconds / 2.0));
        } else {
            std::thread::sleep(Duration::from_secs_f64(seconds));
        }
        let (after, wall) = (usage(), begin.elapsed());
        if has("cancel") {
            recorder.cancel(CancelMode::Delete);
        } else {
            recorder.stop();
        }
        let stopped = Instant::now();
        let result = recorder.wait(Duration::from_secs(20));
        let stop_time = stopped.elapsed();
        let stats = recorder.stats();
        drop(recorder);
        if cycles == 1 {
            let cpu = (after.threads_time - before.threads_time).as_secs_f64() / wall.as_secs_f64() * 100.0;
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            println!("result     {result:?}");
            println!("encoder    {:?}, hardware {}, source {:?}", stats.encoder, stats.is_hardware, stats.source);
            println!(
                "pictures   {} written, {} dropped, length {:.3} s, latency {:.1?}, {:.2} MB",
                stats.frames_written,
                stats.frames_dropped,
                stats.elapsed.as_secs_f64(),
                stats.average_encode_latency.unwrap_or_default(),
                stats.file_size.unwrap_or(0) as f64 / 1048576.0
            );
            println!(
                "cost       {cpu:.1} % of one core = {:.1} % CPU, private {:.1} MB, working set {:.1} MB, {} handles",
                cpu / cores as f64,
                after.private,
                after.working_set,
                after.handles
            );
            println!("time       first picture after {start_time:.0?}, file complete after {stop_time:.0?}");
        }
        if path.exists() {
            if cycles == 1
                && let Err(error) = check(&path)
            {
                println!("file       cannot be read: {error}");
            }
            if let Some(tone) = tone {
                println!("sound      tone played at {tone:.3?}, found at {:.3?}", find_tone(&path));
            }
            std::fs::remove_file(&path).expect("delete the recording");
        } else {
            println!("file       does not exist");
        }
        if cycles > 1 {
            show(&format!("cycle {}", cycle + 1));
        }
    }
    show("after");
    if has("settle") {
        std::thread::sleep(Duration::from_secs(12));
        show("later");
    }
}
