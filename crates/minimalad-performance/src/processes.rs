//! One walk over the process table of the kernel. It also covers MsMpEng.exe, which is protected from being opened.

use windows::Win32::Foundation::STATUS_SUCCESS;

use crate::models::{ProcessEntry, ProcessUse, round_to};
use crate::native::{
    NtQuerySystemInformation, STATUS_INFO_LENGTH_MISMATCH, SYSTEM_PROCESS_INFORMATION, clock, cycles_percent,
};

const DEV_TOOLS: [&str; 21] = [
    "devenv",
    "msbuild",
    "dotnet",
    "nuget",
    "vbcscompiler",
    "servicehub",
    "vstest",
    "testhost",
    "cl.exe",
    "link.exe",
    "csc.exe",
    "vbc.exe",
    "cargo",
    "rustc",
    "node.exe",
    "esbuild",
    "tsc",
    "webpack",
    "vite",
    "rider",
    "code.exe",
];

pub fn is_dev_tool(name: &str) -> bool {
    DEV_TOOLS.iter().any(|tool| name.get(..tool.len()).is_some_and(|start| start.eq_ignore_ascii_case(tool)))
}

const TOP: usize = 10;
const MB: f64 = 1024.0 * 1024.0;

/// SYSTEM_PROCESS_INFORMATION of 64-bit Windows, without the thread list that follows it.
#[repr(C)]
struct Row {
    next: u32,
    threads: u32,
    private_working_set: u64,
    hard_faults: u32,
    peak_threads: u32,
    cycles: u64,
    created: i64,
    user_time: i64,
    kernel_time: i64,
    name_bytes: u16,
    name_capacity: u16,
    name: *const u16,
    priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    key: usize,
    memory: [usize; 12],
    operations: [i64; 3],
    read_bytes: u64,
    written_bytes: u64,
    other_bytes: u64,
}
const _: () = {
    assert!(std::mem::offset_of!(Row, cycles) == 24);
    assert!(std::mem::offset_of!(Row, name) == 64);
    assert!(std::mem::offset_of!(Row, pid) == 80);
    assert!(std::mem::offset_of!(Row, read_bytes) == 232);
    assert!(size_of::<Row>() == 256);
};

impl Row {
    fn name(&self) -> &[u16] {
        if self.name.is_null() {
            return &[];
        }
        // SAFETY: the kernel points the name into the buffer that holds this row, with this length.
        unsafe { std::slice::from_raw_parts(self.name, usize::from(self.name_bytes / 2)) }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Other,
    Defender,
    Ui,
    Service,
}

fn kind_of(row: &Row, own_pid: usize) -> Kind {
    if row.pid == own_pid {
        return Kind::Ui;
    }
    let name = row.name();
    if !matches!(name.first(), Some(&c) if c == u16::from(b'M') || c == u16::from(b'm')) {
        return Kind::Other;
    }
    let is = |text: &str| {
        name.len() == text.len()
            && name.iter().zip(text.bytes()).all(|(&c, t)| u8::try_from(c).is_ok_and(|c| c.eq_ignore_ascii_case(&t)))
    };
    if is("MsMpEng.exe") {
        Kind::Defender
    } else if is("MinimalAD.exe") || is("MinimalAD.UI.exe") {
        Kind::Ui
    } else if is("MinimalAD.Service.exe") {
        Kind::Service
    } else {
        Kind::Other
    }
}

/// Counters of one process at the previous walk.
#[derive(Clone, Copy)]
struct Previous {
    pid: usize,
    created: i64,
    cycles: u64,
    read: u64,
    written: u64,
}

/// A row with its rates. The name still points into the table.
#[derive(Clone, Copy)]
struct Candidate {
    row: *const Row,
    usage: ProcessUse,
    /// False for a process that was not there at the previous walk.
    has_rates: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Watched {
    pub defender: Option<ProcessUse>,
    pub ui: Option<ProcessUse>,
    pub service: Option<ProcessUse>,
}

#[derive(Default)]
pub struct Top {
    pub cpu: Vec<ProcessEntry>,
    pub memory: Vec<ProcessEntry>,
    pub disk: Vec<ProcessEntry>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Only Defender and MinimalAD.
    Watched,
    /// Remember the counters of every process, so that the next walk has rates for all of them.
    All,
    /// Also build the three top lists.
    Top,
}

pub struct ProcessTable {
    /// Reused for every walk. `u64` for the alignment of the rows.
    buffer: Vec<u64>,
    previous: Vec<Previous>,
    current: Vec<Previous>,
    candidates: Vec<Candidate>,
    /// CPU clock and time of the last walk.
    last_clock: u64,
    last_walk: Option<std::time::Instant>,
    cores: u32,
    own_pid: usize,
}

impl ProcessTable {
    pub fn new(cores: u32) -> Self {
        Self {
            buffer: Vec::new(),
            previous: Vec::with_capacity(8),
            current: Vec::with_capacity(8),
            candidates: Vec::new(),
            last_clock: 0,
            last_walk: None,
            cores,
            own_pid: std::process::id() as usize,
        }
    }

    pub fn since_last_walk(&self) -> Option<std::time::Duration> {
        self.last_walk.map(|at| at.elapsed())
    }

    fn read(&mut self) -> bool {
        for _ in 0..5 {
            let (size, mut needed) = ((self.buffer.len() * 8) as u32, 0);
            // SAFETY: `size` is the length of the buffer in bytes.
            let status = unsafe {
                NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, self.buffer.as_mut_ptr().cast(), size, &mut needed)
            };
            match status {
                s if s == STATUS_SUCCESS.0 => return needed as usize >= size_of::<Row>(),
                STATUS_INFO_LENGTH_MISMATCH => {
                    // Room for processes and threads that start later, so that growing stays rare.
                    let bytes = needed.max(size) as usize + 48 * 1024;
                    // Free the old buffer first; its content is worthless.
                    self.buffer = Vec::new();
                    self.buffer = vec![0; bytes.div_ceil(8)];
                }
                _ => return false,
            }
        }
        false
    }

    pub fn walk(&mut self, scope: Scope) -> Option<(Watched, Top)> {
        if !self.read() {
            return None;
        }
        let (now, at) = (clock(), std::time::Instant::now());
        let elapsed = now.wrapping_sub(self.last_clock);
        let seconds = self.last_walk.map_or(0.0, |last| at.duration_since(last).as_secs_f64());
        (self.last_clock, self.last_walk) = (now, Some(at));

        let mut watched = Watched::default();
        self.current.clear();
        self.candidates.clear();
        let mut offset = 0;
        // The table keeps its order between two walks, so the previous entry is nearly always the next one.
        let mut hint = 0;
        loop {
            // SAFETY: a successful query fills the buffer with rows linked by `next`, all within its length.
            let row = unsafe { &*self.buffer.as_ptr().cast::<u8>().add(offset).cast::<Row>() };
            let kind = kind_of(row, self.own_pid);
            // Process 0 is the idle time.
            if row.pid != 0 && (scope >= Scope::All || kind != Kind::Other) {
                let (older, newer) = self.previous.split_at(hint);
                let found = newer.iter().chain(older).position(|p| p.pid == row.pid && p.created == row.created);
                let mut usage =
                    ProcessUse { memory_mb: round_to(row.private_working_set as f64 / MB, 1), ..Default::default() };
                if let Some(found) = found.filter(|_| seconds > 0.05) {
                    let index = (hint + found) % self.previous.len();
                    hint = index + 1;
                    let before = self.previous[index];
                    let rate = |new: u64, old: u64| (new.saturating_sub(old) as f64 / seconds).round();
                    let cycles = row.cycles.saturating_sub(before.cycles);
                    usage.cpu_percent = round_to(cycles_percent(cycles, elapsed, self.cores), 2);
                    usage.read_bytes_per_second = rate(row.read_bytes, before.read);
                    usage.write_bytes_per_second = rate(row.written_bytes, before.written);
                }
                self.current.push(Previous {
                    pid: row.pid,
                    created: row.created,
                    cycles: row.cycles,
                    read: row.read_bytes,
                    written: row.written_bytes,
                });
                match kind {
                    Kind::Defender => add(&mut watched.defender, usage),
                    Kind::Ui => add(&mut watched.ui, usage),
                    Kind::Service => add(&mut watched.service, usage),
                    Kind::Other => {}
                }
                if scope == Scope::Top {
                    self.candidates.push(Candidate { row, usage, has_rates: found.is_some() });
                }
            }
            if row.next == 0 {
                break;
            }
            offset += row.next as usize;
        }
        std::mem::swap(&mut self.previous, &mut self.current);

        let disk = |u: &ProcessUse| u.read_bytes_per_second + u.write_bytes_per_second;
        let top = Top {
            cpu: self.top(true, |u| u.cpu_percent),
            memory: self.top(false, |u| u.memory_mb),
            disk: self.top(true, disk),
        };
        if scope == Scope::Watched && self.current.capacity() > 64 {
            // The panel was closed: give back what only the top lists needed.
            self.candidates = Vec::new();
            self.current = Vec::with_capacity(8);
            self.previous.shrink_to(8);
        }
        Some((watched, top))
    }

    /// The ten largest, picked in one pass instead of sorting all processes.
    fn top(&self, is_rate: bool, key: impl Fn(&ProcessUse) -> f64) -> Vec<ProcessEntry> {
        let mut best: [Option<(f64, &Candidate)>; TOP] = [None; TOP];
        for candidate in self.candidates.iter().filter(|c| c.has_rates || !is_rate) {
            let value = key(&candidate.usage);
            let Some(at) = best.iter().position(|slot| slot.is_none_or(|(v, _)| value > v)) else { continue };
            best[at..].rotate_right(1);
            best[at] = Some((value, candidate));
        }
        best.iter()
            .flatten()
            .map(|(_, candidate)| {
                // SAFETY: the candidates are from the walk that is still in the buffer.
                let row = unsafe { &*candidate.row };
                let name = String::from_utf16_lossy(row.name());
                ProcessEntry {
                    pid: row.pid as u32,
                    is_dev_tool: is_dev_tool(&name),
                    name: if name.is_empty() { format!("PID {}", row.pid) } else { name },
                    usage: candidate.usage,
                }
            })
            .collect()
    }
}

fn add(total: &mut Option<ProcessUse>, usage: ProcessUse) {
    let total = total.get_or_insert_default();
    total.cpu_percent = round_to(total.cpu_percent + usage.cpu_percent, 2);
    total.memory_mb = round_to(total.memory_mb + usage.memory_mb, 1);
    total.read_bytes_per_second += usage.read_bytes_per_second;
    total.write_bytes_per_second += usage.write_bytes_per_second;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_dev_tools_by_prefix() {
        for name in ["MSBuild.exe", "ServiceHub.Host.exe", "cl.exe", "rustc.exe"] {
            assert!(is_dev_tool(name), "{name}");
        }
        for name in ["claude.exe", "explorer.exe", "é", ""] {
            assert!(!is_dev_tool(name), "{name}");
        }
    }

    #[test]
    fn measures_this_process_and_ranks_the_others() {
        let mut table = ProcessTable::new(crate::native::core_count());
        let (watched, top) = table.walk(Scope::Watched).unwrap();
        assert!(watched.ui.unwrap().memory_mb > 0.1);
        assert!(top.memory.is_empty());
        // Other processes have no rates yet, so only the memory list can be right.
        let (_, top) = table.walk(Scope::Top).unwrap();
        assert_eq!(top.memory.len(), 10);
        assert!(top.cpu.len() < 10);

        let started = std::time::Instant::now();
        while started.elapsed().as_millis() < 300 {
            std::hint::black_box(clock());
        }
        let (watched, top) = table.walk(Scope::Top).unwrap();
        assert_eq!(top.cpu.len(), 10);
        assert!(top.memory.is_sorted_by(|a, b| a.usage.memory_mb >= b.usage.memory_mb));
        assert!(top.cpu.is_sorted_by(|a, b| a.usage.cpu_percent >= b.usage.cpu_percent));
        // One busy thread is one core. Other tests and builds may take part of it away.
        let one_core = 100.0 / f64::from(table.cores);
        let own = watched.ui.unwrap().cpu_percent;
        assert!(own > one_core * 0.1, "{own}");

        for _ in 0..2 {
            assert!(table.walk(Scope::Watched).unwrap().0.ui.is_some());
        }
        assert!(table.previous.capacity() <= 64 && table.candidates.capacity() == 0);
    }
}
