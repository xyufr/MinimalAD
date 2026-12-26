//! The background thread behind the taskbar monitor, the overview and the detail panel.

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::thread::JoinHandle;

use minimalad_core::config::{PerfMetricKind, PerformanceMonitorConfig};
use minimalad_win32::OwnedHandle;
use parking_lot::Mutex;
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, INFINITE, SetEvent, SetWaitableTimerEx,
    TIMER_ALL_ACCESS, WaitForMultipleObjects,
};
use windows::core::{PCWSTR, Result};

use crate::collector::{Collector, Needs};
use crate::history::{HistoryStore, write_csv};
use crate::models::{HistoryPoint, HistoryRange, Snapshot, SpikeIncident};
use crate::native::{clock, core_count, cycles_percent, thread_cycles};
use crate::spikes::{AlertSettings, SpikeTracker};

/// Why sampling is paused. It runs again when no reason is left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PauseReason {
    DisplayOff = 1,
    Suspended = 2,
    SessionLocked = 4,
}

/// What the sampling thread itself has cost.
#[derive(Clone, Copy, Debug, Default)]
pub struct SamplingCost {
    pub samples: u64,
    /// CPU cycles of the thread, and of the clock since it started.
    pub cycles: u64,
    pub elapsed_cycles: u64,
}

impl SamplingCost {
    /// Average share of the whole CPU in percent.
    pub fn cpu_percent(&self) -> f64 {
        cycles_percent(self.cycles, self.elapsed_cycles, core_count())
    }
}

/// The part of the config the thread looks at. Copied, so that no sample clones the texts and lists.
#[derive(Clone, Copy)]
struct Settings {
    interval_ms: i32,
    gpu: bool,
    disk: bool,
    network: bool,
    alert: AlertSettings,
}

impl From<&PerformanceMonitorConfig> for Settings {
    fn from(c: &PerformanceMonitorConfig) -> Self {
        Self {
            interval_ms: c.refresh_interval_ms,
            gpu: c.is_enabled(PerfMetricKind::Gpu),
            disk: c.is_enabled(PerfMetricKind::Ssd),
            network: c.is_enabled(PerfMetricKind::Net),
            alert: c.into(),
        }
    }
}

type Notifier = Arc<dyn Fn() + Send + Sync>;
type AlertHandler = Arc<dyn Fn(&SpikeIncident) + Send + Sync>;

struct Shared {
    config: Mutex<PerformanceMonitorConfig>,
    settings: Mutex<Settings>,
    latest: Mutex<Option<Snapshot>>,
    history: Mutex<HistoryStore>,
    spikes: Mutex<SpikeTracker>,
    notifier: Mutex<Option<Notifier>>,
    alert_handler: Mutex<Option<AlertHandler>>,
    paused: AtomicU32,
    overview_open: AtomicBool,
    detail_open: AtomicBool,
    /// Take a sample now instead of at the next tick.
    refresh: AtomicBool,
    stop: AtomicBool,
    samples: AtomicU64,
    wake: OwnedHandle,
}

impl Shared {
    fn wake(&self) {
        // SAFETY: the event lives as long as `self`.
        let _ = unsafe { SetEvent(self.wake.raw()) };
    }
}

struct Running {
    thread: JoinHandle<()>,
    started: u64,
}

/// Samples in the background from [`Monitor::start`] to [`Monitor::stop`] or drop. All methods return at once, except
/// `stop`, which waits for a sample in progress, and those that say they use a file.
pub struct Monitor {
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

impl Monitor {
    /// `spike_log` is normally `logs_dir(data_root()).join("defender-spikes.jsonl")`.
    pub fn new(mut config: PerformanceMonitorConfig, spike_log: PathBuf) -> Result<Self> {
        config.normalize();
        // SAFETY: a new unnamed event that resets itself, owned right away.
        let wake = unsafe { OwnedHandle::new(CreateEventW(None, false, false, PCWSTR::null())?) }
            .ok_or_else(windows::core::Error::from_thread)?;
        let shared = Shared {
            settings: Mutex::new((&config).into()),
            history: Mutex::new(HistoryStore::new(config.history_retention_hours)),
            config: Mutex::new(config),
            latest: Mutex::new(None),
            spikes: Mutex::new(SpikeTracker::new(spike_log)),
            notifier: Mutex::new(None),
            alert_handler: Mutex::new(None),
            paused: AtomicU32::new(0),
            overview_open: AtomicBool::new(false),
            detail_open: AtomicBool::new(false),
            refresh: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            samples: AtomicU64::new(0),
            wake,
        };
        Ok(Self { shared: Arc::new(shared), running: Mutex::new(None) })
    }

    /// Called on the sampling thread after every sample. Keep it short, for example `PostMessage`.
    pub fn set_notifier(&self, notifier: impl Fn() + Send + Sync + 'static) {
        *self.shared.notifier.lock() = Some(Arc::new(notifier));
    }

    /// Called on the sampling thread when Defender has been busy for the configured time, outside the cooldown.
    pub fn set_alert_handler(&self, handler: impl Fn(&SpikeIncident) + Send + Sync + 'static) {
        *self.shared.alert_handler.lock() = Some(Arc::new(handler));
    }

    pub fn start(&self) -> Result<()> {
        let mut running = self.running.lock();
        if running.is_some() {
            return Ok(());
        }
        // SAFETY: a new unnamed timer, owned right away.
        let timer = unsafe { OwnedHandle::new(CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0)?) }
            .ok_or_else(windows::core::Error::from_thread)?;
        self.shared.stop.store(false, SeqCst);
        self.shared.samples.store(0, SeqCst);
        let shared = self.shared.clone();
        let started = clock();
        let thread = std::thread::Builder::new()
            .name("performance-monitor".into())
            .stack_size(256 * 1024)
            .spawn(move || run(&shared, &timer))
            .map_err(|_| windows::core::Error::from_thread())?;
        *running = Some(Running { thread, started });
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(running) = self.running.lock().take() {
            self.shared.stop.store(true, SeqCst);
            self.shared.wake();
            let _ = running.thread.join();
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().is_some()
    }

    pub fn config(&self) -> PerformanceMonitorConfig {
        self.shared.config.lock().clone()
    }

    pub fn set_config(&self, mut config: PerformanceMonitorConfig) {
        config.normalize();
        *self.shared.settings.lock() = (&config).into();
        self.shared.history.lock().set_retention_hours(config.history_retention_hours);
        *self.shared.config.lock() = config;
        self.refresh();
    }

    /// Adds or removes one reason to pause. While paused the thread sleeps without a timer.
    pub fn set_paused(&self, reason: PauseReason, paused: bool) {
        let bit = reason as u32;
        let before =
            if paused { self.shared.paused.fetch_or(bit, SeqCst) } else { self.shared.paused.fetch_and(!bit, SeqCst) };
        if (before & bit != 0) != paused {
            self.shared.wake();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(SeqCst) != 0
    }

    /// While open, cores, frequency, temperatures, GPU, disk and network are measured whatever the taskbar shows.
    pub fn set_overview_open(&self, open: bool) {
        if self.shared.overview_open.swap(open, SeqCst) != open && open {
            self.refresh();
        }
    }

    /// Like the overview, and also the top lists of processes.
    pub fn set_detail_open(&self, open: bool) {
        if self.shared.detail_open.swap(open, SeqCst) != open && open {
            self.refresh();
        }
    }

    /// Samples now and once more shortly after, when rates of newly added metrics are known.
    pub fn refresh(&self) {
        self.shared.refresh.store(true, SeqCst);
        self.shared.wake();
    }

    /// `None` until the first sample, about a quarter of a second after the start.
    pub fn latest(&self) -> Option<Snapshot> {
        self.shared.latest.lock().clone()
    }

    pub fn history(&self, range: HistoryRange) -> Vec<HistoryPoint> {
        self.shared.history.lock().range(range)
    }

    /// The newest samples for the taskbar graphs, oldest first. Returns how many were copied; does not allocate.
    pub fn copy_recent(&self, out: &mut [HistoryPoint]) -> usize {
        self.shared.history.lock().copy_recent(out)
    }

    /// Writes a file.
    pub fn export_history(&self, path: &Path, range: HistoryRange) -> std::io::Result<()> {
        write_csv(path, &self.history(range))
    }

    /// Changes when [`Monitor::recent_spikes`] would return something new.
    pub fn spike_revision(&self) -> u64 {
        self.shared.spikes.lock().revision()
    }

    /// Newest first. Reads the log file, so call it when a panel opens and when the revision changes.
    pub fn recent_spikes(&self, count: usize) -> Vec<SpikeIncident> {
        self.shared.spikes.lock().recent(count)
    }

    /// Deletes the log file.
    pub fn clear_spikes(&self) -> std::io::Result<()> {
        self.shared.spikes.lock().clear()
    }

    /// `None` while stopped.
    pub fn sampling_cost(&self) -> Option<SamplingCost> {
        let running = self.running.lock();
        let running = running.as_ref()?;
        Some(SamplingCost {
            samples: self.shared.samples.load(SeqCst),
            cycles: thread_cycles(HANDLE(running.thread.as_raw_handle())),
            elapsed_cycles: clock().wrapping_sub(running.started),
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Long enough for useful rates, short enough to feel immediate.
const FIRST_SAMPLE_MS: i32 = 250;

fn arm(timer: &OwnedHandle, first_ms: i32, interval_ms: i32) {
    // Negative means relative, in units of 100 ns.
    let due = -i64::from(first_ms) * 10_000;
    // Windows may move a tick by a tenth of the interval, to handle it together with other timers.
    let tolerance = interval_ms as u32 / 10;
    // SAFETY: the timer is open and `due` is only read during the call.
    let _ = unsafe { SetWaitableTimerEx(timer.raw(), &due, interval_ms, None, None, None, tolerance) };
}

fn run(shared: &Shared, timer: &OwnedHandle) {
    let mut collector = Collector::new();
    let mut snapshot = Snapshot::default();
    let mut paused = false;
    let mut interval = shared.settings.lock().interval_ms;
    arm(timer, FIRST_SAMPLE_MS, interval);

    loop {
        // SAFETY: both handles outlive the call.
        let woken = unsafe { WaitForMultipleObjects(&[shared.wake.raw(), timer.raw()], false, INFINITE) };
        if woken == WAIT_FAILED || shared.stop.load(SeqCst) {
            return;
        }
        let ticked = woken.0 == 1;

        if shared.paused.load(SeqCst) != 0 {
            if !paused {
                paused = true;
                // SAFETY: the timer is open.
                let _ = unsafe { CancelWaitableTimer(timer.raw()) };
                collector.release();
            }
            continue;
        }
        let settings = *shared.settings.lock();
        if paused {
            paused = false;
            interval = settings.interval_ms;
            collector.prime();
            arm(timer, FIRST_SAMPLE_MS, interval);
            continue;
        }

        let refresh = shared.refresh.swap(false, SeqCst);
        if !ticked && !refresh {
            continue;
        }
        if refresh || interval != settings.interval_ms {
            interval = settings.interval_ms;
            arm(timer, FIRST_SAMPLE_MS, interval);
        }
        sample(shared, &mut collector, &mut snapshot, settings);
    }
}

fn sample(shared: &Shared, collector: &mut Collector, snapshot: &mut Snapshot, settings: Settings) {
    let index = shared.samples.fetch_add(1, SeqCst);
    let detail = shared.detail_open.load(SeqCst);
    let details = detail || shared.overview_open.load(SeqCst);
    let (busy, unknown) = {
        let spikes = shared.spikes.lock();
        (spikes.is_above_threshold(), spikes.needs_processes())
    };
    let needs = Needs {
        details,
        gpu: details || settings.gpu,
        disk: details || settings.disk,
        network: details || settings.network,
        all_processes: detail || busy,
        // During a spike a new list every few samples is enough.
        top_processes: detail || (busy && (unknown || index.is_multiple_of(5))),
    };
    collector.sample(needs, snapshot);
    let alert = {
        let mut history = shared.history.lock();
        (snapshot.defender_average_24h, snapshot.defender_peak_24h) = history.defender_stats();
        history.add(snapshot.history_point());
        drop(history);
        let mut spikes = shared.spikes.lock();
        spikes.evaluate(snapshot.time, snapshot.defender_cpu(), &snapshot.top_cpu, settings.alert)
    };
    *shared.latest.lock() = Some(snapshot.clone());

    // Called without a lock held, so that they may use the monitor.
    let notifier = shared.notifier.lock().clone();
    if let Some(notify) = notifier {
        notify();
    }
    if let Some(incident) = alert {
        let handler = shared.alert_handler.lock().clone();
        if let Some(handle) = handler {
            handle(&incident);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    fn monitor(name: &str) -> (Monitor, Receiver<()>, PathBuf) {
        let log = std::env::temp_dir().join(format!("minimalad-monitor-{name}-{}.jsonl", std::process::id()));
        // The slowest interval, so that only requested samples arrive during a test.
        let config = PerformanceMonitorConfig { refresh_interval_ms: 5000, ..Default::default() };
        let monitor = Monitor::new(config, log.clone()).unwrap();
        let (sender, receiver) = channel();
        monitor.set_notifier(move || {
            let _ = sender.send(());
        });
        (monitor, receiver, log)
    }

    const LONG: Duration = Duration::from_secs(4);

    #[test]
    fn samples_when_something_opens_and_sleeps_while_paused() {
        let (monitor, samples, _) = monitor("open");
        assert!(monitor.latest().is_none() && monitor.sampling_cost().is_none());
        monitor.start().unwrap();
        monitor.start().unwrap();
        samples.recv_timeout(LONG).unwrap();
        let first = monitor.latest().unwrap();
        assert!(first.ram_total_gb > 1.0 && first.top_memory.is_empty() && first.gpu_percent.is_none());

        // One sample at once, and one with all the rates.
        monitor.set_detail_open(true);
        samples.recv_timeout(LONG).unwrap();
        assert_eq!(monitor.latest().unwrap().top_memory.len(), 10);
        samples.recv_timeout(LONG).unwrap();
        let detail = monitor.latest().unwrap();
        assert_eq!(detail.top_cpu.len(), 10);
        assert!(!detail.cores.is_empty());
        monitor.set_detail_open(false);

        monitor.set_paused(PauseReason::DisplayOff, true);
        monitor.set_paused(PauseReason::SessionLocked, true);
        monitor.set_paused(PauseReason::DisplayOff, false);
        assert!(monitor.is_paused());
        while samples.recv_timeout(Duration::from_millis(100)).is_ok() {}
        monitor.refresh();
        assert!(samples.recv_timeout(Duration::from_millis(600)).is_err());
        monitor.set_paused(PauseReason::SessionLocked, false);
        samples.recv_timeout(LONG).unwrap();

        let mut points = [HistoryPoint::default(); 16];
        let count = monitor.copy_recent(&mut points);
        assert_eq!(count as u64, monitor.sampling_cost().unwrap().samples);
        assert_eq!(monitor.history(HistoryRange::Seconds60).len(), count);
        monitor.stop();
        assert!(!monitor.is_running());
    }

    #[test]
    fn follows_a_changed_config() {
        let (monitor, samples, log) = monitor("config");
        monitor.start().unwrap();
        samples.recv_timeout(LONG).unwrap();
        let mut config = monitor.config();
        config.refresh_interval_ms = 1;
        config.enabled_metrics.push(PerfMetricKind::Net);
        monitor.set_config(config);
        assert_eq!(monitor.config().refresh_interval_ms, 500);
        for _ in 0..4 {
            samples.recv_timeout(LONG).unwrap();
        }
        let snapshot = monitor.latest().unwrap();
        assert!(snapshot.net_down_bytes_per_second.is_some() && snapshot.disk_read_bytes_per_second.is_none());
        drop(monitor);
        let _ = std::fs::remove_file(log);
    }
}
