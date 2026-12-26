//! Turns pictures into H.264 and writes them with the sound to an MP4 file, on its own thread.
//! The encoder is driven directly instead of through the sink writer, so that the graphics card that shows the screen
//! also encodes it, and pictures never have to leave its memory.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use minimalad_win32::{from_wide, wide};
use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::{E_FAIL, ERROR_TIMEOUT, LUID};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Error, GUID, Interface, PCWSTR, Ref, Result};

use crate::audio_timeline::{BYTES_PER_FRAME, CHANNELS, SAMPLE_RATE, to_ticks};
use crate::media::{Media, Portable};
use crate::video_format::VideoFormat;

/// 160 kbit/s; the encoder only accepts a few fixed rates.
const AAC_BYTES_PER_SECOND: u32 = 20000;
/// Pictures that can be on their way. Each one takes memory of the graphics card; when all are in use, one is left out.
const POOL_SIZE: u32 = 6;
/// Pictures that wait for the encoder without the graphics card.
const MAX_WAITING: usize = 4;
/// An encoder that is silent for so long will not answer any more.
const STALL_TIME: Duration = Duration::from_secs(10);

/// Pictures in the memory of the graphics card that the encoder gives back when it is done with them.
pub(crate) struct PicturePool(IMFVideoSampleAllocatorEx);

impl PicturePool {
    pub fn new(media: &Media, manager: &IMFDXGIDeviceManager, format: &VideoFormat) -> Result<Self> {
        let allocator = media.allocator()?;
        let attributes = media.attributes()?;
        // SAFETY: plain calls on valid objects.
        unsafe {
            attributes.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            attributes.SetUINT32(&MF_SA_D3D11_USAGE, D3D11_USAGE_DEFAULT.0 as u32)?;
            allocator.SetDirectXManager(manager)?;
            allocator.InitializeSampleAllocatorEx(
                2,
                POOL_SIZE,
                &attributes,
                &media.video_type(&MFVideoFormat_NV12, format)?,
            )?;
        }
        Ok(Self(allocator))
    }

    /// `None` when the encoder still uses all of them.
    pub fn take(&self) -> Result<Option<(IMFSample, ID3D11Texture2D, u32)>> {
        // SAFETY: plain calls; `texture` receives an owned reference of the requested interface.
        unsafe {
            let sample = match self.0.AllocateSample() {
                Ok(sample) => sample,
                Err(error) if error.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(error) => return Err(error),
            };
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut texture = std::ptr::null_mut();
            buffer.GetResource(&ID3D11Texture2D::IID, &mut texture)?;
            Ok(Some((sample, ID3D11Texture2D::from_raw(texture), buffer.GetSubresourceIndex()?)))
        }
    }
}

impl Drop for PicturePool {
    fn drop(&mut self) {
        // SAFETY: plain call.
        let _ = unsafe { self.0.UninitializeSampleAllocator() };
    }
}

/// Copies bytes into a new sample; `fill` writes them.
pub(crate) fn memory_sample(
    media: &Media,
    bytes: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<IMFSample> {
    // SAFETY: while locked, the buffer has at least `bytes` writable bytes. They are cleared because new memory may
    // hold anything.
    unsafe {
        let buffer = media.buffer(bytes as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        data.write_bytes(0, bytes);
        let result = fill(std::slice::from_raw_parts_mut(data, bytes));
        buffer.Unlock()?;
        result?;
        buffer.SetCurrentLength(bytes as u32)?;
        let sample = media.sample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}

/// An H.264 encoder that is ready for the first picture.
struct Transform {
    activate: IMFActivate,
    transform: IMFTransform,
    /// Encoders of graphics cards announce what they need; the one of Windows is asked.
    events: Option<IMFMediaEventGenerator>,
    provides_samples: bool,
    output_bytes: u32,
    name: String,
    hardware: bool,
}

impl Transform {
    fn open(media: &Media, format: &VideoFormat, card: Option<(&IMFDXGIDeviceManager, LUID)>) -> Result<Option<Self>> {
        let candidates = match card {
            Some((_, luid)) => {
                let attributes = media.attributes()?;
                let mut bytes = [0; 8];
                bytes[..4].copy_from_slice(&luid.LowPart.to_ne_bytes());
                bytes[4..].copy_from_slice(&luid.HighPart.to_ne_bytes());
                // SAFETY: plain call; the slice carries its length.
                unsafe { attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &bytes)? };
                media.encoders(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&attributes))?
            }
            None => media.encoders(MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, None)?,
        };
        let mut failure = None;
        for activate in candidates {
            // Some graphics drivers refuse certain sizes or are out of encoder sessions.
            match Self::configure(media, format, &activate, card.map(|c| c.0)) {
                Ok(transform) => return Ok(Some(transform)),
                Err(error) => {
                    failure = Some(error);
                    // SAFETY: plain call.
                    let _ = unsafe { activate.ShutdownObject() };
                }
            }
        }
        failure.map_or(Ok(None), Err)
    }

    fn configure(
        media: &Media,
        format: &VideoFormat,
        activate: &IMFActivate,
        manager: Option<&IMFDXGIDeviceManager>,
    ) -> Result<Self> {
        // SAFETY: plain calls on valid objects. The manager is alive as long as the encoder, which holds a reference.
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            let asynchronous = transform.GetAttributes().is_ok_and(|attributes| {
                attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0
                    && attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).is_ok()
            });
            if let Some(manager) = manager {
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            }
            if let Ok(codec) = transform.cast::<ICodecAPI>() {
                // Wishes; an encoder that does not know one of them still works.
                let set = |key: &GUID, value: VARIANT| drop(codec.SetValue(key, &value));
                set(
                    &CODECAPI_AVEncCommonRateControlMode,
                    VARIANT::from(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32),
                );
                set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(format.bit_rate));
                // A complete picture every two seconds, so that players can jump to any place quickly.
                set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(format.frame_rate.per_second() * 2));
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
                if manager.is_some() {
                    set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
                }
            }
            let output = media.video_type(&MFVideoFormat_H264, format)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, format.bit_rate)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            transform.SetOutputType(0, &output, 0)?;
            transform.SetInputType(0, &media.video_type(&MFVideoFormat_NV12, format)?, 0)?;
            let info = transform.GetOutputStreamInfo(0)?;
            let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            let mut name = [0; 256];
            let _ = activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, None);
            Ok(Self {
                activate: activate.clone(),
                events: if asynchronous { Some(transform.cast()?) } else { None },
                provides_samples: info.dwFlags & provides as u32 != 0,
                output_bytes: info.cbSize.max(format.width as u32 * format.height as u32 * 3 / 2),
                name: from_wide(&name),
                hardware: manager.is_some(),
                transform,
            })
        }
    }

    fn message(&self, message: MFT_MESSAGE_TYPE) -> Result<()> {
        // SAFETY: none of the messages used here has a parameter.
        unsafe { self.transform.ProcessMessage(message, 0) }
    }

    /// `None` when there is no finished picture.
    fn output(&self, media: &Media) -> Result<Option<IMFSample>> {
        for _ in 0..4 {
            let own = if self.provides_samples {
                None
            } else {
                let sample = media.sample()?;
                // SAFETY: plain call.
                unsafe { sample.AddBuffer(&media.buffer(self.output_bytes)?)? };
                Some(sample)
            };
            let mut output =
                [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(own), ..Default::default() }];
            let mut status = 0;
            // SAFETY: the array has one entry for the only stream. Both references are taken out exactly once.
            let (result, sample) = unsafe {
                let result = self.transform.ProcessOutput(0, &mut output, &mut status);
                drop(std::mem::ManuallyDrop::take(&mut output[0].pEvents));
                (result, std::mem::ManuallyDrop::take(&mut output[0].pSample))
            };
            match result {
                Ok(()) => return Ok(sample),
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // The encoder has filled in details of its format.
                    // SAFETY: plain calls.
                    unsafe { self.transform.SetOutputType(0, &self.transform.GetOutputAvailableType(0, 0)?, 0)? };
                    if self.events.is_some() {
                        return Ok(None);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        let _ = self.message(MFT_MESSAGE_NOTIFY_END_STREAMING);
        // SAFETY: plain calls; nothing uses the encoder afterwards.
        unsafe {
            if self.hardware {
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            }
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

#[derive(Default)]
struct Work {
    pictures: VecDeque<(Portable<IMFSample>, i64, Instant)>,
    sounds: VecDeque<Portable<IMFSample>>,
    events: VecDeque<Portable<IMFAsyncResult>>,
    finish: bool,
    abort: bool,
}

#[derive(Default)]
struct Queue {
    work: Mutex<Work>,
    changed: Condvar,
}

/// Receives the announcements of the encoder on a thread of Media Foundation and only passes them on.
struct Listener(Arc<Queue>);

windows::core::implement_decl! {
    impl Listener as Listener_Impl: [IMFAsyncCallback]
}

impl IMFAsyncCallback_Impl for Listener_Impl {
    fn GetParameters(&self, flags: *mut u32, queue: *mut u32) -> Result<()> {
        // `Invoke` only takes a moment, so it may run directly on the thread that has the news.
        // SAFETY: Media Foundation passes valid outputs.
        unsafe {
            flags.write(MFASYNC_FAST_IO_PROCESSING_CALLBACK);
            queue.write(MFASYNC_CALLBACK_QUEUE_STANDARD);
        }
        Ok(())
    }

    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> Result<()> {
        if let Some(result) = result.as_ref() {
            self.0.work.lock().events.push_back(Portable(result.clone()));
            self.0.changed.notify_one();
        }
        Ok(())
    }
}

/// The MP4 file.
struct Mp4File {
    writer: IMFSinkWriter,
    video: u32,
    audio: u32,
}

impl Mp4File {
    /// `video` is the exact format of the encoder; the pictures are written as they are.
    fn create(media: &Media, path: &Path, video: &IMFMediaType, first: &IMFSample) -> Result<Self> {
        // SAFETY: plain calls on valid objects; the path is null-terminated and lives during the call.
        unsafe {
            if video.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0) == 0
                && let Some(header) = with_bytes(first, sequence_header)?
            {
                video.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &header)?;
            }
            let attributes = media.attributes()?;
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            // Picture and sound come from the same thread, so waiting for the other one would never end.
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let path = wide(path);
            let writer = media.sink_writer(PCWSTR(path.as_ptr()), &attributes)?;
            let video_stream = writer.AddStream(video)?;
            writer.SetInputMediaType(video_stream, video, None)?;
            let audio_stream = writer.AddStream(&audio_type(media, &MFAudioFormat_AAC, AAC_BYTES_PER_SECOND)?)?;
            let pcm = audio_type(media, &MFAudioFormat_PCM, SAMPLE_RATE as u32 * BYTES_PER_FRAME as u32)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, BYTES_PER_FRAME as u32)?;
            writer.SetInputMediaType(audio_stream, &pcm, None)?;
            writer.BeginWriting()?;
            Ok(Self { writer, video: video_stream, audio: audio_stream })
        }
    }

    fn write(&self, stream: u32, sample: &IMFSample) -> Result<()> {
        // SAFETY: plain call.
        unsafe { self.writer.WriteSample(stream, sample) }
    }

    /// Writes the index of the file; without it no player can open the video.
    fn complete(self) -> Result<()> {
        // SAFETY: plain call.
        unsafe { self.writer.Finalize() }
    }
}

fn audio_type(media: &Media, subtype: &GUID, bytes_per_second: u32) -> Result<IMFMediaType> {
    let media_type = media.media_type(&MFMediaType_Audio, subtype)?;
    // SAFETY: plain calls on a valid object.
    unsafe {
        media_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        media_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE as u32)?;
        media_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        media_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
    }
    Ok(media_type)
}

fn with_bytes<T>(sample: &IMFSample, read: impl FnOnce(&[u8]) -> T) -> Result<T> {
    let (mut data, mut length) = (std::ptr::null_mut(), 0);
    // SAFETY: while locked, the buffer has `length` readable bytes.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let result = read(std::slice::from_raw_parts(data, length as usize));
        buffer.Unlock()?;
        Ok(result)
    }
}

/// The parameter sets (types 7 and 8) at the start of an H.264 stream, with their start codes.
fn sequence_header(stream: &[u8]) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push((i, stream[i + 3] & 0x1F));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut header = Vec::new();
    for (n, &(start, kind)) in starts.iter().enumerate() {
        if kind == 7 || kind == 8 {
            let mut end = starts.get(n + 1).map_or(stream.len(), |next| next.0);
            // The zero before the next start code belongs to that one.
            while end > start + 4 && stream[end - 1] == 0 {
                end -= 1;
            }
            header.push(0);
            header.extend_from_slice(&stream[start..end]);
        }
    }
    (!header.is_empty()).then_some(header)
}

/// Read by the user interface while the encoder works.
#[derive(Default)]
pub(crate) struct Progress {
    pub encoded: AtomicU64,
    /// Time from handing pictures over until they were encoded, in microseconds.
    pub encode_time: AtomicU64,
}

/// How the work of the encoder ended.
#[derive(Debug)]
pub(crate) struct Ending {
    pub error: Option<Error>,
    /// The file can be played.
    pub is_complete: bool,
    /// Without any encoded picture another encoder can still be tried.
    pub had_output: bool,
}

pub(crate) struct Encoder {
    queue: Arc<Queue>,
    thread: Option<JoinHandle<Ending>>,
    pub name: String,
}

impl Encoder {
    /// `card` is given to encode on the graphics card. `None` when there is no such encoder.
    pub fn start(
        media: &Arc<Media>,
        format: &VideoFormat,
        card: Option<(&IMFDXGIDeviceManager, LUID)>,
        path: &Path,
        progress: &Arc<Progress>,
    ) -> Result<Option<Self>> {
        let Some(transform) = Transform::open(media, format, card)? else { return Ok(None) };
        let queue = Arc::new(Queue::default());
        let name = transform.name.clone();
        let worker = Portable(Worker {
            transform,
            media: Arc::clone(media),
            queue: Arc::clone(&queue),
            path: path.to_path_buf(),
            progress: Arc::clone(progress),
            file: None,
            early_sounds: Vec::new(),
            waiting: VecDeque::new(),
        });
        let thread = std::thread::Builder::new().name("Video encoder".into()).spawn(move || {
            let _com = ComApartment::new(COINIT_MULTITHREADED);
            let worker = worker;
            let Portable(worker) = worker;
            worker.run()
        })?;
        Ok(Some(Self { queue, thread: Some(thread), name }))
    }

    /// True while too many pictures wait.
    pub fn is_behind(&self) -> bool {
        self.queue.work.lock().pictures.len() >= MAX_WAITING
    }

    pub fn write_picture(&self, sample: IMFSample, time: i64, duration: i64) -> Result<()> {
        // SAFETY: plain calls.
        unsafe {
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
        }
        self.queue.work.lock().pictures.push_back((Portable(sample), time, Instant::now()));
        self.queue.changed.notify_one();
        Ok(())
    }

    /// `position` is in audio frames; each call has to continue where the last one ended.
    pub fn write_sound(&self, media: &Media, position: i64, samples: &[u8]) -> Result<()> {
        let sample = memory_sample(media, samples.len(), |out| {
            out.copy_from_slice(samples);
            Ok(())
        })?;
        let (start, end) = (to_ticks(position), to_ticks(position + (samples.len() / BYTES_PER_FRAME) as i64));
        // SAFETY: plain calls.
        unsafe {
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration(end - start)?;
        }
        self.queue.work.lock().sounds.push_back(Portable(sample));
        self.queue.changed.notify_one();
        Ok(())
    }

    /// True when the encoder gave up; `end` tells why.
    pub fn has_failed(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Encodes what is waiting and completes the file, or leaves it unfinished.
    pub fn end(mut self, abort: bool) -> Ending {
        self.request_end(abort);
        let ending = self.thread.take().and_then(|t| t.join().ok());
        ending.unwrap_or(Ending { error: Some(E_FAIL.into()), is_complete: false, had_output: true })
    }

    fn request_end(&self, abort: bool) {
        let mut work = self.queue.work.lock();
        work.finish = true;
        work.abort |= abort;
        drop(work);
        self.queue.changed.notify_one();
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.request_end(true);
            let _ = thread.join();
        }
    }
}

struct Worker {
    transform: Transform,
    media: Arc<Media>,
    queue: Arc<Queue>,
    path: PathBuf,
    progress: Arc<Progress>,
    file: Option<Mp4File>,
    /// Sound from before the first encoded picture, which is needed to create the file.
    early_sounds: Vec<IMFSample>,
    /// Pictures inside the encoder.
    waiting: VecDeque<(i64, Instant)>,
}

enum Task {
    Event(IMFAsyncResult),
    Sound(IMFSample),
    Picture(IMFSample, i64, Instant),
    Drain,
    Abort,
}

impl Worker {
    fn run(mut self) -> Ending {
        let result = self.encode();
        let had_output = self.file.is_some();
        let aborted = matches!(result, Ok(false));
        let mut error = result.err();
        let mut is_complete = false;
        if let Some(file) = self.file.take()
            && !aborted
        {
            // Also after an error, for example a full disk: what was recorded until then may still be usable.
            match file.complete() {
                Ok(()) => is_complete = true,
                Err(e) => error = error.or(Some(e)),
            }
        }
        Ending { error, is_complete, had_output }
    }

    /// False when the recording was given up.
    fn encode(&mut self) -> Result<bool> {
        let transform = &self.transform.transform;
        let listener: IMFAsyncCallback = Listener(Arc::clone(&self.queue)).into();
        let events = self.transform.events.clone();
        self.transform.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)?;
        self.transform.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM)?;
        if let Some(events) = &events {
            // SAFETY: the listener lives as long as the encoder needs it, because it is reference-counted.
            unsafe { events.BeginGetEvent(&listener, None)? };
        }
        let transform = transform.clone();
        // How many pictures the encoder asked for. The one of Windows takes a picture at any time.
        let mut wanted = if events.is_some() { 0 } else { 1 };
        let mut draining = false;
        loop {
            match self.next_task(wanted > 0, draining)? {
                Task::Abort => return Ok(false),
                Task::Sound(sample) => match &self.file {
                    Some(file) => file.write(file.audio, &sample)?,
                    None => self.early_sounds.push(sample),
                },
                Task::Picture(sample, time, handed_over) => {
                    self.waiting.push_back((time, handed_over));
                    // SAFETY: plain call.
                    unsafe { transform.ProcessInput(0, &sample, 0)? };
                    drop(sample);
                    if events.is_some() {
                        wanted -= 1;
                    } else {
                        while let Some(sample) = self.transform.output(&self.media)? {
                            self.write_picture(&sample)?;
                        }
                    }
                }
                Task::Drain => {
                    draining = true;
                    self.transform.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM)?;
                    self.transform.message(MFT_MESSAGE_COMMAND_DRAIN)?;
                    if events.is_none() {
                        while let Some(sample) = self.transform.output(&self.media)? {
                            self.write_picture(&sample)?;
                        }
                        return self.finish();
                    }
                }
                Task::Event(result) => {
                    let Some(events) = &events else { continue };
                    // SAFETY: `result` belongs to the last request of this generator.
                    let (kind, status) = unsafe {
                        let event = events.EndGetEvent(&result)?;
                        (event.GetType()?, event.GetStatus()?)
                    };
                    status.ok()?;
                    let kind = MF_EVENT_TYPE(kind as i32);
                    if kind == METransformNeedInput {
                        wanted += 1;
                    } else if kind == METransformHaveOutput {
                        if let Some(sample) = self.transform.output(&self.media)? {
                            self.write_picture(&sample)?;
                        }
                    } else if kind == METransformDrainComplete {
                        return self.finish();
                    } else if kind == MEError {
                        return Err(E_FAIL.into());
                    }
                    // SAFETY: as above.
                    unsafe { events.BeginGetEvent(&listener, None)? };
                }
            }
        }
    }

    /// Writes sound that arrived together with the end.
    fn finish(&mut self) -> Result<bool> {
        let rest = std::mem::take(&mut self.queue.work.lock().sounds);
        let Some(file) = &self.file else { return Err(E_FAIL.into()) };
        for Portable(sample) in rest {
            file.write(file.audio, &sample)?;
        }
        Ok(true)
    }

    /// Waits until there is something to do.
    fn next_task(&self, takes_picture: bool, draining: bool) -> Result<Task> {
        let mut work = self.queue.work.lock();
        loop {
            if work.abort {
                return Ok(Task::Abort);
            }
            if let Some(Portable(event)) = work.events.pop_front() {
                return Ok(Task::Event(event));
            }
            if let Some(Portable(sample)) = work.sounds.pop_front() {
                return Ok(Task::Sound(sample));
            }
            if takes_picture && let Some((Portable(sample), time, handed_over)) = work.pictures.pop_front() {
                return Ok(Task::Picture(sample, time, handed_over));
            }
            if work.finish && work.pictures.is_empty() && !draining {
                return Ok(Task::Drain);
            }
            // While nothing is expected from the encoder, for example during a pause, waiting may take any time.
            if draining || !work.pictures.is_empty() {
                if self.queue.changed.wait_for(&mut work, STALL_TIME).timed_out() {
                    return Err(ERROR_TIMEOUT.to_hresult().into());
                }
            } else {
                self.queue.changed.wait(&mut work);
            }
        }
    }

    fn write_picture(&mut self, sample: &IMFSample) -> Result<()> {
        // SAFETY: plain call.
        let time = unsafe { sample.GetSampleTime() }?;
        if let Some(i) = self.waiting.iter().position(|w| w.0 == time) {
            let (_, handed_over) = self.waiting.swap_remove_back(i).unwrap_or((0, Instant::now()));
            self.progress.encode_time.fetch_add(handed_over.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        if self.file.is_none() {
            // SAFETY: plain call.
            let video = unsafe { self.transform.transform.GetOutputCurrentType(0)? };
            let file = Mp4File::create(&self.media, &self.path, &video, sample)?;
            for sound in self.early_sounds.drain(..) {
                file.write(file.audio, &sound)?;
            }
            self.file = Some(file);
        }
        if let Some(file) = &self.file {
            file.write(file.video, sample)?;
        }
        self.progress.encoded.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_parameter_sets() {
        // Delimiter, parameter sets with long and short start codes, then a picture.
        let stream = [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(Some(vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]), sequence_header(&stream));
        assert_eq!(None, sequence_header(&[0, 0, 1, 0x65, 1]));
        assert_eq!(None, sequence_header(&[]));
    }
}
