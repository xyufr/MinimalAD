//! What the developer overlay learns from the rest of the program. All of it is one flag check while the overlay is off.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use minimalad_toolkit::Frame;

const NONE: u64 = u64::MAX;

struct Counters {
    on: AtomicBool,
    frames: AtomicU64,
    /// Sums in microseconds since the last record.
    render: AtomicU64,
    total: AtomicU64,
    ipc: AtomicU64,
    startup: AtomicU64,
}

/// Cheap to clone and usable on every thread. The shell calls [`Telemetry::frame`] in `View::presented` of its windows,
/// [`Telemetry::ipc`] after each answer of the service, and [`Telemetry::startup`] once.
#[derive(Clone)]
pub struct Telemetry(Arc<Counters>);

/// Averages since the last call.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub frames: u64,
    pub render_ms: Option<f64>,
    pub frame_ms: Option<f64>,
    pub ipc_ms: Option<f64>,
    pub startup_ms: Option<f64>,
}

impl Default for Telemetry {
    fn default() -> Self {
        let zero = || AtomicU64::new(0);
        Self(Arc::new(Counters {
            on: AtomicBool::new(false),
            frames: zero(),
            render: zero(),
            total: zero(),
            ipc: AtomicU64::new(NONE),
            startup: AtomicU64::new(NONE),
        }))
    }
}

impl Telemetry {
    pub fn is_on(&self) -> bool {
        self.0.on.load(Relaxed)
    }

    pub(crate) fn set_on(&self, on: bool) {
        self.0.on.store(on, Relaxed);
        COUNT_ALLOCATIONS.store(on, Relaxed);
        if on {
            self.take();
            self.0.ipc.store(NONE, Relaxed);
        }
    }

    pub fn frame(&self, frame: Frame) {
        if self.is_on() {
            self.0.frames.fetch_add(1, Relaxed);
            self.0.render.fetch_add(frame.render.as_micros() as u64, Relaxed);
            self.0.total.fetch_add(frame.total.as_micros() as u64, Relaxed);
        }
    }

    /// Time from a request to the answer of the service.
    pub fn ipc(&self, latency: Duration) {
        if self.is_on() {
            self.0.ipc.store(latency.as_micros() as u64, Relaxed);
        }
    }

    /// Time from the start of the process to the first picture.
    pub fn startup(&self, time: Duration) {
        self.0.startup.store(time.as_micros() as u64, Relaxed);
    }

    pub(crate) fn take(&self) -> Reading {
        let c = &*self.0;
        let (frames, render, total) = (c.frames.swap(0, Relaxed), c.render.swap(0, Relaxed), c.total.swap(0, Relaxed));
        let average = |sum: u64| (frames > 0).then_some(sum as f64 / frames as f64 / 1000.0);
        let known = |v: u64| (v != NONE).then_some(v as f64 / 1000.0);
        Reading {
            frames,
            render_ms: average(render),
            frame_ms: average(total),
            ipc_ms: known(c.ipc.load(Relaxed)),
            startup_ms: known(c.startup.load(Relaxed)),
        }
    }
}

static COUNT_ALLOCATIONS: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

/// The system allocator, which counts while the overlay is on. Optional; without it the overlay shows N/A:
/// `#[global_allocator] static ALLOCATOR: CountingAllocator = CountingAllocator;`
pub struct CountingAllocator;

fn count() {
    if COUNT_ALLOCATIONS.load(Relaxed) {
        ALLOCATIONS.fetch_add(1, Relaxed);
    }
}

// SAFETY: every call goes on to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller keeps the contract of the trait.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: as above.
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// Allocations since the overlay went on, `None` when [`CountingAllocator`] is not installed.
pub(crate) fn allocations() -> Option<u64> {
    std::hint::black_box(Box::new(0u8));
    let count = ALLOCATIONS.load(Relaxed);
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_only_while_on() {
        let t = Telemetry::default();
        let frame = Frame { render: Duration::from_millis(2), total: Duration::from_millis(5), share: 1.0 };
        t.frame(frame);
        t.ipc(Duration::from_millis(1));
        t.startup(Duration::from_millis(80));
        assert_eq!(t.take(), Reading { startup_ms: Some(80.0), ..Default::default() });
        t.set_on(true);
        t.frame(frame);
        t.frame(Frame { render: Duration::from_millis(4), ..frame });
        t.ipc(Duration::from_millis(3));
        let r = t.take();
        assert_eq!((r.frames, r.render_ms, r.frame_ms, r.ipc_ms), (2, Some(3.0), Some(5.0), Some(3.0)));
        assert_eq!(t.take().frames, 0);
        t.set_on(false);
    }
}
