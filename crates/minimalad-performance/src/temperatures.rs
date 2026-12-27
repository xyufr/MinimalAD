//! Temperatures that are asked from drivers and the firmware directly.
//!
//! A faulty driver can stop the whole PC on such a question, and no error handling in a program helps then. So a PC
//! with a doubtful driver is not asked at all, a question runs on a thread of its own, and one that was not answered
//! before the PC had to be restarted is never asked again. What cannot be read is not shown.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use minimalad_win32::registry::{Hive, Key};

use crate::counters::ThermalZones;
use crate::gpu::{self, Card};
use crate::storage::DriveTemperature;
use crate::trace::{self, Trace};

const INTERVAL: Duration = Duration::from_secs(10);
/// After this time without an answer the old values are not shown any more.
const PATIENCE: Duration = Duration::from_secs(3);
const NOTE: &str = "temperatures.pending";

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Where to note an open question. Without a folder nothing is remembered.
pub fn set_note_folder(folder: PathBuf) {
    let _ = FOLDER.set(folder);
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wanted {
    pub gpu: bool,
    pub drive: bool,
    pub cpu: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub gpu: Option<f64>,
    pub drive: Option<f64>,
    pub cpu: Option<f64>,
}

trait Source: Send + 'static {
    /// Whether this PC may be asked. Called once, before the first question.
    fn is_safe(&mut self) -> bool;
    fn read(&mut self, wanted: Wanted) -> Readings;
}

/// Reads in the background, so that a slow answer never delays the other figures.
pub struct Temperatures(Reader<Hardware>);

impl Temperatures {
    pub fn new() -> Self {
        Self(Reader::new(Hardware::new(), FOLDER.get().map(|folder| Note::new(folder))))
    }

    /// The next call of [`Temperatures::update`] asks again.
    pub fn restart(&mut self) {
        self.0.asked = None;
    }

    /// New values, which can be empty, or `None` when nothing has changed.
    pub fn update(&mut self, wanted: Wanted) -> Option<Readings> {
        self.0.update(wanted)
    }
}

struct Reader<S> {
    /// Away while a thread works with it. A thread that never ends keeps it, so that there is never a second one.
    idle: Option<Asker<S>>,
    working: Option<JoinHandle<(Asker<S>, Readings)>>,
    asked: Option<Instant>,
    overdue: bool,
}

impl<S: Source> Reader<S> {
    fn new(source: S, note: Option<Note>) -> Self {
        Self { idle: Some(Asker { source, note, safe: None }), working: None, asked: None, overdue: false }
    }

    fn update(&mut self, wanted: Wanted) -> Option<Readings> {
        let mut news = None;
        if let Some(thread) = self.working.take_if(|t| t.is_finished()) {
            self.overdue = false;
            let (asker, readings) = thread.join().ok()?;
            self.idle = Some(asker);
            news = Some(readings);
        }
        if self.working.is_some() {
            let late = self.asked.is_some_and(|at| at.elapsed() >= PATIENCE);
            return (late && !std::mem::replace(&mut self.overdue, true)).then(Readings::default);
        }
        if self.asked.is_none_or(|at| at.elapsed() >= INTERVAL)
            && let Some(mut asker) = self.idle.take()
        {
            self.asked = Some(Instant::now());
            self.working = std::thread::Builder::new()
                .name("temperatures".into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let readings = asker.ask(wanted);
                    (asker, readings)
                })
                .ok();
        }
        news
    }
}

struct Asker<S> {
    source: S,
    note: Option<Note>,
    safe: Option<bool>,
}

impl<S: Source> Asker<S> {
    fn ask(&mut self, wanted: Wanted) -> Readings {
        let (source, note) = (&mut self.source, &self.note);
        let safe = *self.safe.get_or_insert_with(|| {
            if note.as_ref().is_some_and(Note::is_from_a_dead_pc) {
                trace::report("temperatures stay off: the PC was restarted before they were answered");
                return false;
            }
            source.is_safe()
        });
        // What cannot be remembered is not worth the risk.
        if !safe || note.as_ref().is_some_and(|n| !n.write()) {
            return Readings::default();
        }
        let readings = source.read(wanted);
        if let Some(note) = note {
            note.remove();
        }
        readings
    }
}

/// A file that exists while a question is open. It holds the number of the Windows start.
struct Note {
    file: PathBuf,
    start: Option<u32>,
}

impl Note {
    fn new(folder: &Path) -> Self {
        Self { file: folder.join(NOTE), start: windows_start() }
    }

    /// When only this program was closed during a question, the PC has survived it, so it may be asked again.
    fn is_from_a_dead_pc(&self) -> bool {
        match std::fs::read_to_string(&self.file) {
            Ok(text) => self.start.is_none_or(|start| text.trim().parse() != Ok(start)),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }

    /// Returns when it is on the disk.
    fn write(&self) -> bool {
        let write = || {
            let mut file = File::create(&self.file)?;
            write!(file, "{}", self.start.unwrap_or_default())?;
            file.sync_all()
        };
        write().is_ok()
    }

    fn remove(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Windows counts its starts here.
fn windows_start() -> Option<u32> {
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
    Key::open(Hive::LocalMachine, KEY)?.dword("BootId")
}

struct Hardware {
    card: Option<Card>,
    drive: DriveTemperature,
    zones: ThermalZones,
    traces: [Trace; 3],
}

impl Hardware {
    fn new() -> Self {
        Self {
            card: None,
            drive: DriveTemperature::default(),
            zones: ThermalZones::default(),
            traces: ["graphics temperature", "drive temperature", "mainboard temperature (ACPI)"].map(Trace::new),
        }
    }
}

/// A PC whose main graphics are from Intel froze right when the temperatures were asked for the first time.
fn may_ask(card: Option<&Card>) -> bool {
    card.is_some_and(|card| card.vendor != gpu::INTEL)
}

impl Source for Hardware {
    fn is_safe(&mut self) -> bool {
        self.card = gpu::primary();
        let safe = may_ask(self.card.as_ref());
        if !safe {
            trace::report("temperatures stay off: graphics from Intel, or unknown");
        }
        safe
    }

    fn read(&mut self, wanted: Wanted) -> Readings {
        if trace::acts_stuck() {
            loop {
                std::thread::park();
            }
        }
        let [gpu, drive, cpu] = &mut self.traces;
        let luid = self.card.as_ref().filter(|_| wanted.gpu).map(|card| card.luid);
        Readings {
            gpu: luid.and_then(|luid| gpu.ask(|| gpu::kernel_temperature(luid))),
            drive: if wanted.drive { drive.ask(|| self.drive.read()) } else { None },
            cpu: if wanted.cpu { cpu.ask(|| self.zones.read()) } else { None },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use super::*;

    const WARM: Readings = Readings { gpu: Some(50.0), drive: Some(40.0), cpu: None };
    const ALL: Wanted = Wanted { gpu: true, drive: true, cpu: true };

    /// Answers once for every message, and ends the wait when the sender is gone.
    struct Fake {
        go: Receiver<()>,
        safe: bool,
    }

    impl Source for Fake {
        fn is_safe(&mut self) -> bool {
            self.safe
        }

        fn read(&mut self, _: Wanted) -> Readings {
            let _ = self.go.recv();
            WARM
        }
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("minimalad-temperatures-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn note(&self, start: u32) -> Note {
            Note { file: self.0.join(NOTE), start: Some(start) }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn wait<S: Source>(reader: &mut Reader<S>) -> Readings {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(10) {
            if let Some(readings) = reader.update(ALL) {
                return readings;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    #[test]
    fn a_question_without_an_answer_delays_nothing_and_clears_the_values() {
        let folder = Folder::new("stuck");
        let (sender, go) = channel();
        let mut reader = Reader::new(Fake { go, safe: true }, Some(folder.note(7)));
        let begun = Instant::now();
        assert_eq!(reader.update(ALL), None);
        assert_eq!(reader.update(ALL), None);
        assert!(begun.elapsed() < Duration::from_secs(1));
        reader.asked = Instant::now().checked_sub(INTERVAL * 2);
        assert_eq!(reader.update(ALL), Some(Readings::default()), "old values must not stay");
        assert_eq!(reader.update(ALL), None);
        assert!(reader.idle.is_none(), "no second question while one is open");

        sender.send(()).unwrap();
        assert_eq!(wait(&mut reader), WARM);
    }

    #[test]
    fn a_question_that_stopped_the_pc_is_never_asked_again() {
        let folder = Folder::new("dead");
        assert!(folder.note(7).write());
        for start in [8, 9] {
            let (_sender, go) = channel();
            let mut reader = Reader::new(Fake { go, safe: true }, Some(folder.note(start)));
            // The fake would wait forever if it were asked.
            assert_eq!(wait(&mut reader), Readings::default());
        }
        std::fs::write(folder.0.join(NOTE), "").unwrap();
        assert!(folder.note(9).is_from_a_dead_pc(), "an empty file is what a power cut can leave");
    }

    #[test]
    fn closing_the_program_during_a_question_changes_nothing() {
        let folder = Folder::new("closed");
        assert!(folder.note(7).write());
        let (sender, go) = channel();
        drop(sender);
        let mut reader = Reader::new(Fake { go, safe: true }, Some(folder.note(7)));
        assert_eq!(wait(&mut reader), WARM);
        assert!(!folder.0.join(NOTE).exists());
    }

    #[test]
    fn a_doubtful_pc_is_not_asked() {
        let (_sender, go) = channel();
        let mut reader = Reader::new(Fake { go, safe: false }, None);
        assert_eq!(wait(&mut reader), Readings::default());

        let card = |vendor| Card { name: "".into(), memory: 0, luid: 0, vendor };
        assert!(!may_ask(None) && !may_ask(Some(&card(gpu::INTEL))));
        assert!(may_ask(Some(&card(gpu::NVIDIA))));
    }

    #[test]
    fn without_a_place_for_the_note_nothing_is_asked() {
        let folder = Folder::new("missing");
        let note = Note { file: folder.0.join("missing").join(NOTE), start: Some(7) };
        let (_sender, go) = channel();
        assert_eq!(wait(&mut Reader::new(Fake { go, safe: true }, Some(note))), Readings::default());
    }
}
