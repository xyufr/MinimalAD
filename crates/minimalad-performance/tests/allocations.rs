//! The default metrics must not touch the heap once the monitor runs. Alone in its file because of the allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::mpsc::channel;
use std::time::Duration;

use minimalad_core::config::PerformanceMonitorConfig;
use minimalad_performance::Monitor;

struct Counting;

thread_local!(static ALLOCATIONS: Cell<usize> = const { Cell::new(0) });

// SAFETY: forwards to the system allocator and only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: allocated by `System` above.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn default_metrics_do_not_allocate() {
    let log = std::env::temp_dir().join(format!("minimalad-allocations-{}.jsonl", std::process::id()));
    let config = PerformanceMonitorConfig {
        refresh_interval_ms: 500,
        // A busy Defender would add the list of processes.
        defender_alert_cpu_threshold: 100.0,
        ..Default::default()
    };
    let monitor = Monitor::new(config, log).unwrap();
    let (sender, receiver) = channel();
    // The notifier runs on the sampling thread. The channel allocates by itself, so the counter restarts after it.
    monitor.set_notifier(move || {
        let _ = sender.send(ALLOCATIONS.get());
        ALLOCATIONS.set(0);
    });
    monitor.start().unwrap();
    let counts: Vec<_> = (0..16).map(|_| receiver.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
    // The table of processes may have to grow once when many programs start during the test.
    let allocating = counts.iter().skip(2).filter(|count| **count > 0).count();
    assert!(allocating <= 1, "{counts:?}");
}
