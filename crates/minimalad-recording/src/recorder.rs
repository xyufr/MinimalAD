//! Runs one recording: the pace of the pictures, the sound, and the state that the user interface shows.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use minimalad_win32::{OwnedHandle, wide};
use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::{E_INVALIDARG, HANDLE, HWND};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::core::{Error, PCWSTR, Result};

use crate::audio_timeline::{AudioTimeline, BYTES_PER_FRAME, to_frames};
use crate::cursor::Cursor;
use crate::encoder::{Encoder, Ending, PicturePool, Progress, memory_sample};
use crate::geometry::PixelRect;
use crate::gpu::{Compositor, MemoryConverter, VideoConverter, create_device};
use crate::media::Media;
use crate::monitors::PhysicalPixels;
use crate::mouse_buttons::MouseButtons;
use crate::pointer_effects::{Highlights, MouseEffect, PointerEffects};
use crate::screen_source::{ScreenSource, adapter_of};
use crate::system_sound::SystemSound;
use crate::video_format::{FrameRate, VideoFormat};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncoderChoice {
    /// The graphics card that shows the area, or Windows' own encoder if that does not work.
    #[default]
    Automatic,
    Software,
}

pub struct RecordingOptions {
    /// Physical screen pixels. One monitor, a part of it, or several monitors.
    pub area: PixelRect,
    /// Scale of the monitor, for the size of the mouse effects.
    pub scale: f64,
    pub path: PathBuf,
    pub frame_rate: FrameRate,
    /// Records the sound of the PC; can be changed later. The file always has a sound track.
    pub sound: bool,
    pub mouse_effect: MouseEffect,
    pub draws_pointer: bool,
    /// Clicks on this window (an `HWND`) are not shown, because the window itself is not in the video either. 0 for none.
    pub ignored_window: isize,
    pub encoder: EncoderChoice,
    /// Called once on the thread of the recorder when the result is ready.
    pub on_finished: Option<Box<dyn FnOnce() + Send>>,
}

impl RecordingOptions {
    pub fn new(area: PixelRect, path: PathBuf) -> Self {
        Self {
            area,
            scale: crate::monitor_of(area).map_or(1.0, |m| m.scale),
            path,
            frame_rate: FrameRate::Fps30,
            sound: true,
            mouse_effect: MouseEffect::Colors,
            draws_pointer: true,
            ignored_window: 0,
            encoder: EncoderChoice::Automatic,
            on_finished: None,
        }
    }
}

/// What happens to the video of a canceled recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelMode {
    /// The file is still completed, so that it can be restored: Esc is easily pressed by mistake.
    RecycleBin,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Saved(PathBuf),
    Canceled,
}

#[derive(Clone, Debug)]
pub struct RecordingError {
    pub message: String,
    /// The HRESULT, or 0.
    pub code: i32,
    /// This Windows has no media components, for example an N edition.
    pub is_encoder_missing: bool,
    /// The part until the error, if it can be played.
    pub partial_file: Option<PathBuf>,
}

impl RecordingError {
    /// The text for the user.
    pub fn user_text(&self) -> String {
        if self.is_encoder_missing {
            t("RecordNoEncoder").to_owned()
        } else {
            tf!("RecordFailedFmt", self.message.as_str())
        }
    }

    fn missing_encoder() -> Self {
        Self { message: "No H.264 encoder".to_owned(), code: 0, is_encoder_missing: true, partial_file: None }
    }
}

impl fmt::Display for RecordingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (0x{:08X})", self.message, self.code)
    }
}

impl std::error::Error for RecordingError {}

impl From<Error> for RecordingError {
    fn from(error: Error) -> Self {
        Self { message: error.message(), code: error.code().0, is_encoder_missing: false, partial_file: None }
    }
}

pub type RecordingResult = std::result::Result<Outcome, RecordingError>;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub elapsed: Duration,
    pub format: Option<VideoFormat>,
    /// Pictures handed to the encoder.
    pub frames_written: u64,
    /// Pictures left out because the PC was too slow. The video keeps its speed.
    pub frames_dropped: u64,
    /// `None` until the encoder is running.
    pub encoder: Option<String>,
    pub is_hardware: bool,
    /// How the screen is read.
    pub source: Option<&'static str>,
    pub average_encode_latency: Option<Duration>,
    pub file_size: Option<u64>,
}

/// Does not run while paused, so a pause leaves no gap in the video.
#[derive(Default)]
struct Clock {
    passed: Duration,
    running_since: Option<Instant>,
    is_started: bool,
    is_paused: bool,
}

impl Clock {
    fn elapsed(&self) -> Duration {
        self.passed + self.running_since.map_or(Duration::ZERO, |s| s.elapsed())
    }

    fn start(&mut self) {
        self.is_started = true;
        self.passed = Duration::ZERO;
        self.running_since = (!self.is_paused).then(Instant::now);
    }

    fn stop(&mut self) {
        self.passed = self.elapsed();
        self.running_since = None;
        self.is_started = false;
    }

    fn set_paused(&mut self, paused: bool) {
        if paused {
            self.passed = self.elapsed();
            self.running_since = None;
        } else if self.is_started && self.running_since.is_none() {
            self.running_since = Some(Instant::now());
        }
        self.is_paused = paused;
    }
}

#[derive(Default)]
struct Details {
    format: Option<VideoFormat>,
    encoder: Option<String>,
    is_hardware: bool,
    source: Option<&'static str>,
}

struct Shared {
    path: PathBuf,
    /// Wakes the recorder before its next picture is due.
    wake: OwnedHandle,
    clock: Mutex<Clock>,
    stop: AtomicBool,
    cancel: Mutex<Option<CancelMode>>,
    is_muted: AtomicBool,
    is_sound_available: AtomicBool,
    mouse_effect: AtomicU8,
    ignored_window: AtomicIsize,
    written: AtomicU64,
    dropped: AtomicU64,
    details: Mutex<Details>,
    progress: Arc<Progress>,
    result: Mutex<Option<RecordingResult>>,
    finished: Condvar,
}

/// A running recording. Dropping it stops the recording; the file is still completed in the background, but only
/// [`Recorder::wait`] makes sure of that before the process ends.
pub struct Recorder(Arc<Shared>);

impl Recorder {
    /// Fails when the area is too small. Later errors are part of the result.
    pub fn start(options: RecordingOptions) -> std::result::Result<Self, RecordingError> {
        let RecordingOptions { area, .. } = options;
        if VideoFormat::for_area(area.width, area.height, options.frame_rate).is_none() {
            return Err(Error::from(E_INVALIDARG).into());
        }
        // SAFETY: a new event without a name; the wrapper closes it.
        let wake = unsafe { OwnedHandle::new(CreateEventW(None, false, false, None)?) };
        let shared = Arc::new(Shared {
            path: options.path.clone(),
            wake: wake.ok_or_else(|| Error::from(E_INVALIDARG))?,
            clock: Mutex::default(),
            stop: AtomicBool::new(false),
            cancel: Mutex::new(None),
            is_muted: AtomicBool::new(!options.sound),
            is_sound_available: AtomicBool::new(true),
            mouse_effect: AtomicU8::new(options.mouse_effect as u8),
            ignored_window: AtomicIsize::new(options.ignored_window),
            written: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            details: Mutex::default(),
            progress: Arc::default(),
            result: Mutex::new(None),
            finished: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let started = std::thread::Builder::new().name("Screen recorder".into()).spawn(move || {
            let mut options = options;
            let on_finished = options.on_finished.take();
            let result = run(&worker, &options);
            *worker.result.lock() = Some(result);
            worker.finished.notify_all();
            if let Some(call) = on_finished {
                call();
            }
        });
        started.map_err(|e| RecordingError::from(Error::from(e)))?;
        Ok(Self(shared))
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    pub fn pause(&self) {
        self.0.clock.lock().set_paused(true);
        self.0.wake();
    }

    pub fn resume(&self) {
        self.0.clock.lock().set_paused(false);
        self.0.wake();
    }

    pub fn is_paused(&self) -> bool {
        self.0.clock.lock().is_paused
    }

    /// Length of the video until now.
    pub fn elapsed(&self) -> Duration {
        self.0.clock.lock().elapsed()
    }

    /// Leaves the sound out from now on.
    pub fn set_muted(&self, muted: bool) {
        self.0.is_muted.store(muted, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.0.is_muted.load(Ordering::Relaxed)
    }

    /// False when the PC has no output device that can be recorded.
    pub fn is_sound_available(&self) -> bool {
        self.0.is_sound_available.load(Ordering::Relaxed)
    }

    /// Highlights the pointer and clicks in the video, but not on the screen.
    pub fn set_mouse_effect(&self, effect: MouseEffect) {
        self.0.mouse_effect.store(effect as u8, Ordering::Relaxed);
    }

    pub fn mouse_effect(&self) -> MouseEffect {
        self.0.effect()
    }

    pub fn set_ignored_window(&self, window: isize) {
        self.0.ignored_window.store(window, Ordering::Relaxed);
    }

    /// Ends the recording. Completing the file takes a moment; see [`Recorder::wait`].
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Release);
        self.0.wake();
    }

    /// Ends the recording because the user does not want the video. No effect after [`Recorder::stop`].
    pub fn cancel(&self, mode: CancelMode) {
        if !self.0.stop.load(Ordering::Acquire) {
            *self.0.cancel.lock() = Some(mode);
            self.stop();
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.0.cancel.lock().is_some()
    }

    pub fn is_finished(&self) -> bool {
        self.0.result.lock().is_some()
    }

    /// The result, or `None` if there is none after this time. When Windows shuts down, stop and then wait here before
    /// the last window closes.
    pub fn wait(&self, timeout: Duration) -> Option<RecordingResult> {
        let end = Instant::now() + timeout;
        let mut result = self.0.result.lock();
        while result.is_none() && !self.0.finished.wait_until(&mut result, end).timed_out() {}
        result.clone()
    }

    pub fn stats(&self) -> Stats {
        let details = self.0.details.lock();
        let encoded = self.0.progress.encoded.load(Ordering::Relaxed);
        let time = self.0.progress.encode_time.load(Ordering::Relaxed);
        Stats {
            elapsed: self.elapsed(),
            format: details.format,
            frames_written: self.0.written.load(Ordering::Relaxed),
            frames_dropped: self.0.dropped.load(Ordering::Relaxed),
            encoder: details.encoder.clone(),
            is_hardware: details.is_hardware,
            source: details.source,
            average_encode_latency: time.checked_div(encoded).map(Duration::from_micros),
            file_size: std::fs::metadata(&self.0.path).ok().map(|m| m.len()),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn wake(&self) {
        // SAFETY: the event lives as long as the value.
        let _ = unsafe { SetEvent(self.wake.raw()) };
    }

    fn effect(&self) -> MouseEffect {
        MouseEffect::from_index(self.mouse_effect.load(Ordering::Relaxed))
    }

    fn is_paused(&self) -> bool {
        self.clock.lock().is_paused
    }

    fn elapsed(&self) -> Duration {
        self.clock.lock().elapsed()
    }
}

/// Keeps the PC and the screen awake while it lives, and the recording ahead of other programs.
struct Precedence {
    old_class: u32,
}

impl Precedence {
    fn new() -> Self {
        // The class counts for the whole process, because the encoder of the graphics card works on threads of its own
        // that cannot be reached otherwise. With a normal class, a busy processor makes them miss a third of the
        // pictures, although all threads together need only about 1 % of its time.
        // SAFETY: plain calls for the current process and thread.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            let old_class = GetPriorityClass(GetCurrentProcess());
            let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
            Self { old_class }
        }
    }
}

impl Drop for Precedence {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
            if self.old_class != 0 {
                let _ = SetPriorityClass(GetCurrentProcess(), PROCESS_CREATION_FLAGS(self.old_class));
            }
        }
    }
}

fn run(shared: &Shared, options: &RecordingOptions) -> RecordingResult {
    let _com = ComApartment::new(COINIT_MULTITHREADED);
    let _pixels = PhysicalPixels::new();
    let _precedence = Precedence::new();
    let Some(media) = Media::start() else { return Err(RecordingError::missing_encoder()) };
    let media = Arc::new(media?);
    // Reports a folder that cannot be written to at once. An existing file is never touched.
    std::fs::File::create_new(&options.path).map_err(|e| RecordingError::from(Error::from(e)))?;

    let mut ending = Err(RecordingError::missing_encoder());
    let choices: &[bool] = if options.encoder == EncoderChoice::Software { &[false] } else { &[true, false] };
    for &hardware in choices {
        ending = record(shared, options, &media, hardware);
        match &ending {
            // This encoder does not work here; nothing is lost yet.
            Err(_) => {}
            Ok(ending) if ending.error.is_some() && !ending.had_output => {}
            Ok(_) => break,
        }
        if shared.stop.load(Ordering::Acquire) && shared.cancel.lock().is_some() {
            break;
        }
    }

    let canceled = *shared.cancel.lock();
    let is_complete = ending.as_ref().is_ok_and(|e| e.is_complete);
    if !is_complete || canceled == Some(CancelMode::Delete) {
        let _ = std::fs::remove_file(&options.path);
    } else if canceled == Some(CancelMode::RecycleBin) {
        recycle(&options.path)?;
    }
    if canceled.is_some() {
        return Ok(Outcome::Canceled);
    }
    match ending?.error {
        None => Ok(Outcome::Saved(options.path.clone())),
        Some(error) => Err(RecordingError {
            partial_file: is_complete.then(|| options.path.clone()),
            ..RecordingError::from(error)
        }),
    }
}

/// Where converted pictures come from.
enum Converter {
    Card { pool: PicturePool, converter: VideoConverter },
    Memory(MemoryConverter),
}

/// Records with one kind of encoder until the user stops. An error means that it did not even start.
fn record(
    shared: &Shared,
    options: &RecordingOptions,
    media: &Arc<Media>,
    hardware: bool,
) -> std::result::Result<Ending, RecordingError> {
    let format = VideoFormat::for_area(options.area.width, options.area.height, options.frame_rate)
        .ok_or_else(|| Error::from(E_INVALIDARG))?;
    let (width, height) = format.source_size(options.area.width, options.area.height);
    let area = PixelRect { width, height, ..options.area };

    let card = adapter_of(area);
    let (device, context) = match create_device(card.as_ref().map(|c| &c.0)) {
        Ok(created) => created,
        Err(_) if !hardware => create_device(None)?,
        Err(error) => return Err(error.into()),
    };
    let mut compositor = Compositor::new(&device, &context, (width, height), format)?;
    let converter;
    let encoder;
    if hardware {
        let Some((_, luid)) = card else { return Err(RecordingError::missing_encoder()) };
        let (manager, token) = media.device_manager()?;
        // SAFETY: the token belongs to this manager.
        unsafe { manager.ResetDevice(&device, token)? };
        converter = Converter::Card {
            pool: PicturePool::new(media, &manager, &format)?,
            converter: VideoConverter::new(&compositor)?,
        };
        encoder = Encoder::start(media, &format, Some((&manager, luid)), &options.path, &shared.progress)?;
    } else {
        converter = Converter::Memory(MemoryConverter::new(&compositor)?);
        encoder = Encoder::start(media, &format, None, &options.path, &shared.progress)?;
    }
    let encoder = encoder.ok_or_else(RecordingError::missing_encoder)?;
    let mut source = ScreenSource::open(&device, card.map(|c| c.1), area)?;
    source.wait_for_first(&mut compositor)?;
    *shared.details.lock() = Details {
        format: Some(format),
        encoder: Some(encoder.name.clone()),
        is_hardware: hardware,
        source: Some(source.name()),
    };
    shared.written.store(0, Ordering::Relaxed);
    shared.dropped.store(0, Ordering::Relaxed);

    let mut session = Session {
        shared,
        media,
        area,
        draws_pointer: options.draws_pointer,
        interval: format.interval(),
        frame_bytes: (format.width * format.height * 3 / 2) as usize,
        compositor,
        converter,
        encoder: &encoder,
        source,
        timeline: AudioTimeline::default(),
        samples: Vec::new(),
        last: -1,
        effects: PointerEffects::new(options.scale),
        highlights: Highlights::default(),
        cursor: Cursor::default(),
    };
    let result = session.write_all();
    drop(session);
    let abort = *shared.cancel.lock() == Some(CancelMode::Delete);
    let mut ending = encoder.end(abort);
    if let Err(error) = result {
        // What the encoder reports is the cause; the rest follows from it.
        ending.error.get_or_insert(error);
    }
    Ok(ending)
}

struct Session<'a> {
    shared: &'a Shared,
    media: &'a Media,
    area: PixelRect,
    draws_pointer: bool,
    /// Time of one picture in units of 100 ns.
    interval: i64,
    frame_bytes: usize,
    compositor: Compositor,
    converter: Converter,
    encoder: &'a Encoder,
    source: ScreenSource,
    timeline: AudioTimeline,
    /// Sound of one round; the memory is used again.
    samples: Vec<u8>,
    /// Number of the last picture; its time is this times the interval.
    last: i64,
    effects: PointerEffects,
    highlights: Highlights,
    cursor: Cursor,
}

fn ticks(time: Duration) -> i64 {
    (time.as_nanos() / 100) as i64
}

impl Session<'_> {
    fn write_all(&mut self) -> Result<()> {
        let shared = self.shared;
        let timer = Timer::new()?;
        let mut sound = SystemSound::new();
        let mut mouse = MouseButtons::new();
        // Forgets the click that chose the area and sound from before the start.
        mouse.read(HWND::default());
        sound.read(|_, _| {});
        shared.clock.lock().start();
        loop {
            self.write_sound(&mut sound)?;
            let now = shared.elapsed();
            // Also read while paused, so that those clicks do not show up afterwards.
            let click = mouse.read(HWND(shared.ignored_window.load(Ordering::Relaxed) as *mut _));
            self.effects.set_effect(shared.effect());
            let paused = shared.is_paused();
            if !paused {
                for (pressed, right) in [(click.left, false), (click.right, true)] {
                    if pressed {
                        self.effects.click(click.x - self.area.x, click.y - self.area.y, right, now);
                    }
                }
            }
            // The time in the video is the real one, so a slow PC gets fewer pictures but the right speed.
            let number = ticks(now) / self.interval;
            if number != self.last {
                let mut missed = (number - self.last - 1) as u64;
                self.last = number;
                if self.write_picture(mouse.held(), now)? {
                    shared.written.fetch_add(1, Ordering::Relaxed);
                } else {
                    missed += 1;
                }
                shared.dropped.fetch_add(missed, Ordering::Relaxed);
            }
            if self.encoder.has_failed() || shared.stop.load(Ordering::Acquire) {
                break;
            }
            let wait =
                if paused { 500_000 } else { ((self.last + 1) * self.interval - ticks(shared.elapsed())).max(0) };
            timer.wait(wait, shared.wake.raw());
        }
        let has_failed = self.encoder.has_failed();
        if !has_failed {
            self.write_sound(&mut sound)?;
        }
        // The length stays while the file is completed.
        shared.clock.lock().stop();
        if has_failed {
            return Ok(());
        }
        let end = to_frames((self.last + 1) * self.interval);
        let position = self.timeline.position();
        let silence = self.timeline.fill_to(end);
        self.write_silence(position, silence)
    }

    /// False when no memory was free for the picture.
    fn write_picture(&mut self, held: Option<u32>, now: Duration) -> Result<bool> {
        self.source.capture(&mut self.compositor)?;
        // Each picture is drawn again even if nothing has changed: a video needs all of them, and the card does it quickly.
        let position = if self.draws_pointer { self.cursor.position() } else { None };
        let position = position.map(|(x, y)| (x - self.area.x, y - self.area.y));
        self.effects.draw(&mut self.highlights, self.compositor.size(), position, held, now);
        let mut corner = None;
        if let Some((picture, at)) = position.and_then(|p| self.cursor.picture(p)) {
            self.compositor.set_pointer(picture)?;
            corner = Some(at);
        }
        self.compositor.compose(&self.highlights, corner);
        let sample = match &mut self.converter {
            Converter::Card { pool, converter } => {
                let Some((sample, texture, index)) = pool.take()? else { return Ok(false) };
                converter.convert(&texture, index)?;
                sample
            }
            Converter::Memory(converter) => {
                if self.encoder.is_behind() {
                    return Ok(false);
                }
                memory_sample(self.media, self.frame_bytes, |out| converter.convert(&self.compositor, out))?
            }
        };
        self.encoder.write_picture(sample, self.last * self.interval, self.interval)?;
        Ok(true)
    }

    /// Writes what was played since the last call. Also needed during silence: the file is written in the order of
    /// time, so the pictures would wait for the sound.
    fn write_sound(&mut self, sound: &mut SystemSound) -> Result<()> {
        let shared = self.shared;
        let start = self.timeline.position();
        let (timeline, samples) = (&mut self.timeline, &mut self.samples);
        samples.clear();
        sound.read(|data, age| {
            // Read while paused too, but thrown away.
            if shared.is_muted.load(Ordering::Relaxed) || shared.is_paused() {
                return;
            }
            let played_at = ticks(shared.elapsed()) - ticks(age);
            let (silence, skip) = timeline.add(to_frames(played_at), (data.len() / BYTES_PER_FRAME) as i64);
            samples.resize(samples.len() + silence as usize * BYTES_PER_FRAME, 0);
            samples.extend_from_slice(&data[skip as usize * BYTES_PER_FRAME..]);
        });
        shared.is_sound_available.store(sound.is_available(), Ordering::Relaxed);
        let silence = timeline.fill_gap(to_frames(ticks(shared.elapsed())));
        samples.resize(samples.len() + silence as usize * BYTES_PER_FRAME, 0);
        if samples.is_empty() { Ok(()) } else { self.encoder.write_sound(self.media, start, samples) }
    }

    fn write_silence(&mut self, position: i64, frames: i64) -> Result<()> {
        if frames == 0 {
            return Ok(());
        }
        self.samples.clear();
        self.samples.resize(frames as usize * BYTES_PER_FRAME, 0);
        self.encoder.write_sound(self.media, position, &self.samples)
    }
}

/// Wakes up more precisely than a normal wait, without changing the clock rate of the whole system.
struct Timer(OwnedHandle);

impl Timer {
    fn new() -> Result<Self> {
        let access = TIMER_ALL_ACCESS.0;
        // SAFETY: a new timer without a name; the wrapper closes it.
        unsafe {
            let handle = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, access)
                .or_else(|_| CreateWaitableTimerExW(None, None, 0, access))?;
            OwnedHandle::new(handle).map(Self).ok_or_else(Error::from_thread)
        }
    }

    /// Waits for this time in units of 100 ns, or until `wake` is set.
    fn wait(&self, time: i64, wake: HANDLE) {
        // Negative: from now on.
        let due = -time.max(1);
        // SAFETY: both handles are valid during the call. The limit only matters if the timer cannot be set.
        unsafe {
            let _ = SetWaitableTimer(self.0.raw(), &due, 0, None, None, false);
            WaitForMultipleObjects(&[wake, self.0.raw()], false, 200);
        }
    }
}

fn recycle(path: &Path) -> Result<()> {
    // The list of files ends with an empty one.
    let mut from = wide(std::path::absolute(path)?);
    from.push(0);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    // SAFETY: the list lives during the call and is terminated twice.
    let result = unsafe { SHFileOperationW(&mut operation) };
    if result == 0 { Ok(()) } else { Err(windows::Win32::Foundation::WIN32_ERROR(result as u32).to_hresult().into()) }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn a_pause_does_not_count() {
        let mut clock = Clock::default();
        clock.set_paused(false);
        assert_eq!(Duration::ZERO, clock.elapsed());
        clock.start();
        std::thread::sleep(Duration::from_millis(20));
        clock.set_paused(true);
        let paused = clock.elapsed();
        assert!(paused >= Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(paused, clock.elapsed());
        // Pausing twice changes nothing.
        clock.set_paused(true);
        assert_eq!(paused, clock.elapsed());
        clock.set_paused(false);
        clock.set_paused(false);
        std::thread::sleep(Duration::from_millis(5));
        assert!(clock.elapsed() > paused);
    }

    #[test]
    fn paused_before_the_start() {
        let mut clock = Clock::default();
        clock.set_paused(true);
        clock.start();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(Duration::ZERO, clock.elapsed());
        clock.set_paused(false);
        assert!(clock.running_since.is_some());
    }
}
