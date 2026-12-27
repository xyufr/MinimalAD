//! Fills a [`Snapshot`] from Windows. Everything lives on the sampling thread.

use std::time::{Duration, Instant};

use minimalad_core::time::Ticks;

use crate::counters::{CoreCpu, CpuDetails, DiskSpeed, ThermalZones, TotalCpu, memory};
use crate::defender::DefenderStatus;
use crate::gpu::Gpu;
use crate::models::{Snapshot, round_to};
use crate::network::Network;
use crate::processes::{ProcessTable, Scope};
use crate::storage::DriveTemperature;
use crate::trace::{Trace, sensors_allowed};

/// What to measure beside CPU, RAM, Defender and MinimalAD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// Cores, frequency and temperatures, for an open overview or panel.
    pub details: bool,
    pub gpu: bool,
    pub disk: bool,
    pub network: bool,
    /// Follow every process, so that top lists can have rates.
    pub all_processes: bool,
    pub top_processes: bool,
}

const TEMPERATURE_INTERVAL: Duration = Duration::from_secs(10);
/// Libraries stay loaded this long after their last use, so that closing and reopening a panel is cheap.
const KEEP_LOADED: Duration = Duration::from_secs(20);
/// While Defender is calm, the process table is only read about every two seconds.
const CALM_INTERVAL: Duration = Duration::from_millis(1900);
const CALM_CPU: f64 = 15.0;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Something that is loaded on first use and dropped when it has not been used for a while.
struct OnDemand<T> {
    value: Option<T>,
    used: Option<Instant>,
}

impl<T> OnDemand<T> {
    const EMPTY: Self = Self { value: None, used: None };

    fn get(&mut self, needed: bool, load: impl FnOnce() -> Option<T>) -> Option<&mut T> {
        if needed {
            // A failed load is not repeated until the metric was unused for a while.
            if self.used.replace(Instant::now()).is_none() {
                self.value = load();
            }
            return self.value.as_mut();
        }
        if self.used.is_some_and(|at| at.elapsed() >= KEEP_LOADED) {
            *self = Self::EMPTY;
            crate::native::trim_heap();
        }
        None
    }
}

pub struct Collector {
    cpu: TotalCpu,
    cores: CoreCpu,
    processes: ProcessTable,
    defender: DefenderStatus,
    cpu_details: OnDemand<CpuDetails>,
    disk: OnDemand<DiskSpeed>,
    gpu: OnDemand<Gpu>,
    network: OnDemand<Network>,
    zones: ThermalZones,
    drive: DriveTemperature,
    temperatures_read: Option<Instant>,
    details_open: bool,
    traces: Traces,
}

struct Traces {
    cpu: Trace,
    disk: Trace,
    network: Trace,
    gpu: Trace,
    gpu_temperature: Trace,
    drive_temperature: Trace,
    zones: Trace,
    defender: Trace,
}

/// Closed sources are also looked at, to unload them, but that asks nobody.
fn ask<T>(trace: &mut Trace, needed: bool, question: impl FnOnce() -> T) -> T {
    if needed { trace.ask(question) } else { question() }
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector {
    /// Also takes the first readings, so that the next [`Collector::sample`] has rates.
    pub fn new() -> Self {
        let mut collector = Self {
            cpu: TotalCpu::default(),
            cores: CoreCpu::default(),
            processes: ProcessTable::new(crate::native::core_count()),
            defender: DefenderStatus::default(),
            cpu_details: OnDemand::EMPTY,
            disk: OnDemand::EMPTY,
            gpu: OnDemand::EMPTY,
            network: OnDemand::EMPTY,
            zones: ThermalZones::default(),
            drive: DriveTemperature::default(),
            temperatures_read: None,
            details_open: false,
            traces: Traces {
                cpu: Trace::new("processor frequency"),
                disk: Trace::new("disk speed"),
                network: Trace::new("network speed"),
                gpu: Trace::new("graphics load"),
                gpu_temperature: Trace::new("graphics temperature"),
                drive_temperature: Trace::new("drive temperature"),
                zones: Trace::new("mainboard temperature (ACPI)"),
                defender: Trace::new("Defender mode"),
            },
        };
        collector.prime();
        collector
    }

    /// Starts a new measuring interval, so that a pause does not end up in the next averages.
    pub fn prime(&mut self) {
        self.cpu.sample();
        self.processes.walk(Scope::Watched);
    }

    /// Unloads everything that is only loaded on demand.
    pub fn release(&mut self) {
        self.cpu_details = OnDemand::EMPTY;
        self.disk = OnDemand::EMPTY;
        self.gpu = OnDemand::EMPTY;
        self.network = OnDemand::EMPTY;
        self.temperatures_read = None;
        crate::native::trim_heap();
    }

    /// Updates `out`. Allocates nothing unless `needs` asks for more than the default metrics.
    pub fn sample(&mut self, mut needs: Needs, out: &mut Snapshot) {
        needs.gpu &= sensors_allowed();
        out.time = Ticks::now();
        out.cpu_percent = round_to(self.cpu.sample(), 1);
        if let Some((used, total)) = memory() {
            out.ram_percent = round_to(used as f64 * 100.0 / total as f64, 1);
            out.ram_used_gb = round_to(used as f64 / GB, 2);
            out.ram_total_gb = round_to(total as f64 / GB, 2);
        }

        if needs.details {
            if !self.details_open {
                // The last reading is from the previous time a panel was open.
                self.cores = CoreCpu::default();
            }
            self.cores.sample(&mut out.cores);
        } else if self.details_open {
            self.cores = CoreCpu::default();
            out.cores = Vec::new();
            self.defender.panel_closed();
        }
        self.details_open = needs.details;

        let traces = &mut self.traces;
        let (cpu, disk, network) = (&mut self.cpu_details, &mut self.disk, &mut self.network);
        let mhz = || cpu.get(needs.details, || Some(CpuDetails::new())).and_then(CpuDetails::mhz).map(f64::round);
        out.cpu_mhz = ask(&mut traces.cpu, needs.details, mhz);
        (out.disk_read_bytes_per_second, out.disk_write_bytes_per_second) = ask(&mut traces.disk, needs.disk, || {
            disk.get(needs.disk, DiskSpeed::new).map_or((None, None), DiskSpeed::sample)
        });
        (out.net_down_bytes_per_second, out.net_up_bytes_per_second) = ask(&mut traces.network, needs.network, || {
            network.get(needs.network, Network::new).and_then(Network::sample).unzip()
        });
        self.sample_gpu(needs.gpu, out);
        self.sample_temperatures(needs, out);
        self.sample_processes(needs, out);
        let defender = &mut self.defender;
        (out.defender_mode, out.defender_real_time) =
            ask(&mut self.traces.defender, needs.details, || defender.read(needs.details));
    }

    fn sample_gpu(&mut self, needed: bool, out: &mut Snapshot) {
        let gpu = &mut self.gpu;
        let gpu = ask(&mut self.traces.gpu, needed, || {
            gpu.get(needed, || Some(Gpu::new())).map(Gpu::sample).unwrap_or_default()
        });
        out.gpu_percent = gpu.percent.map(|p| round_to(p, 1));
        out.gpu_memory_used_mb = gpu.used_mb.map(f64::round);
        out.gpu_memory_total_mb = gpu.total_mb.map(f64::round);
        out.gpu_memory_percent =
            gpu.used_mb.zip(gpu.total_mb).map(|(used, total)| round_to((used * 100.0 / total).clamp(0.0, 100.0), 1));
        out.gpu_name = gpu.name;
    }

    fn sample_temperatures(&mut self, needs: Needs, out: &mut Snapshot) {
        if !needs.gpu {
            out.gpu_temperature = None;
        }
        if !needs.disk {
            out.system_drive_temperature = None;
        }
        if !needs.details {
            out.cpu_temperature = None;
        }
        if !(needs.gpu || needs.disk || needs.details) {
            self.temperatures_read = None;
            return;
        }
        if self.temperatures_read.is_some_and(|at| at.elapsed() < TEMPERATURE_INTERVAL) {
            return;
        }
        self.temperatures_read = Some(Instant::now());
        if !sensors_allowed() {
            return;
        }
        let traces = &mut self.traces;
        if needs.gpu {
            let gpu = &mut self.gpu;
            out.gpu_temperature = traces.gpu_temperature.ask(|| gpu.value.as_mut().and_then(Gpu::temperature));
        }
        if needs.disk {
            out.system_drive_temperature = traces.drive_temperature.ask(|| self.drive.read());
        }
        if needs.details {
            out.cpu_temperature = traces.zones.ask(|| self.zones.read());
        }
    }

    fn sample_processes(&mut self, needs: Needs, out: &mut Snapshot) {
        out.top_cpu.clear();
        out.top_memory.clear();
        out.top_disk.clear();
        let scope = match needs {
            Needs { top_processes: true, .. } => Scope::Top,
            Needs { all_processes: true, .. } => Scope::All,
            _ => Scope::Watched,
        };
        let due = self.processes.since_last_walk().is_none_or(|elapsed| elapsed >= CALM_INTERVAL);
        // `out` still holds the figures of the last walk.
        if scope == Scope::Watched && out.defender_cpu() < CALM_CPU && !due && out.minimalad_ui.is_some() {
            return;
        }
        if let Some((watched, top)) = self.processes.walk(scope) {
            out.defender = watched.defender;
            out.minimalad_ui = watched.ui;
            out.minimalad_service = watched.service;
            out.top_cpu = top.cpu;
            out.top_memory = top.memory;
            out.top_disk = top.disk;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_real_metrics_without_administrator_or_service() {
        let needs =
            Needs { details: true, gpu: true, disk: true, network: true, all_processes: true, top_processes: true };
        let (mut collector, mut snapshot) = (Collector::new(), Snapshot::default());
        collector.sample(needs, &mut snapshot);
        assert!(snapshot.cores.is_empty(), "no invented values before there are two readings");
        std::thread::sleep(Duration::from_millis(350));
        collector.sample(needs, &mut snapshot);

        assert!((0.0..=100.0).contains(&snapshot.cpu_percent));
        assert!(snapshot.ram_total_gb > 1.0);
        assert!((1.0..=100.0).contains(&snapshot.ram_percent));
        assert_eq!(snapshot.cores.len(), std::thread::available_parallelism().unwrap().get());
        assert_eq!(snapshot.top_cpu.len(), 10);
        assert_eq!(snapshot.top_memory.len(), 10);
        assert!(snapshot.minimalad_memory_mb() > 0.0);
        for speed in [
            snapshot.disk_read_bytes_per_second,
            snapshot.disk_write_bytes_per_second,
            snapshot.net_down_bytes_per_second,
            snapshot.net_up_bytes_per_second,
        ] {
            assert!(speed.is_none_or(|v| v >= 0.0));
        }

        // Without the panel nothing of it stays behind.
        collector.sample(Needs::default(), &mut snapshot);
        collector.release();
        assert!(snapshot.cores.is_empty() && snapshot.top_cpu.is_empty());
        assert_eq!((snapshot.gpu_percent, snapshot.disk_read_bytes_per_second, snapshot.cpu_mhz), (None, None, None));
    }
}
