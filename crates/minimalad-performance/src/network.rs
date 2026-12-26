//! Speed of the physical network adapters.

use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::IpHelper::{MIB_IF_ROW2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};

use crate::native::Library;

const LOOPBACK: u32 = 24;
const TUNNEL: u32 = 131;
/// Reading all interfaces is slow because Windows lists dozens of filter layers, so new adapters are looked for rarely.
const SEARCH_INTERVAL: Duration = Duration::from_secs(15);

struct Adapter {
    luid: u64,
    received: u64,
    sent: u64,
}

pub struct Network {
    table: unsafe extern "system" fn(*mut *mut MIB_IF_TABLE2) -> u32,
    row: unsafe extern "system" fn(*mut MIB_IF_ROW2) -> u32,
    free: unsafe extern "system" fn(*const core::ffi::c_void),
    adapters: Vec<Adapter>,
    searched: Option<Instant>,
    sampled: Instant,
    _library: Library,
}

impl Network {
    pub fn new() -> Option<Self> {
        let library = Library::system("iphlpapi.dll")?;
        // SAFETY: the documented signatures; the pointers live as long as `_library`.
        let mut network = unsafe {
            Self {
                table: library.function(c"GetIfTable2")?,
                row: library.function(c"GetIfEntry2")?,
                free: library.function(c"FreeMibTable")?,
                adapters: Vec::new(),
                searched: None,
                sampled: Instant::now(),
                _library: library,
            }
        };
        network.search();
        Some(network)
    }

    /// Adds adapters that are up and drops the others. Known ones keep their counters.
    fn search(&mut self) {
        self.searched = Some(Instant::now());
        let mut table = std::ptr::null_mut();
        // SAFETY: the function allocates the table.
        if unsafe { (self.table)(&mut table) } != 0 || table.is_null() {
            return;
        }
        // SAFETY: the table holds `NumEntries` rows and is freed below, after the last use.
        let rows = unsafe {
            std::slice::from_raw_parts((&raw const (*table).Table).cast::<MIB_IF_ROW2>(), (*table).NumEntries as usize)
        };
        let known = std::mem::take(&mut self.adapters);
        for row in rows.iter().filter(|row| is_physical(row)) {
            // SAFETY: every bit pattern is a valid number.
            let luid = unsafe { row.InterfaceLuid.Value };
            let old = known.iter().find(|a| a.luid == luid);
            let (received, sent) = old.map_or((row.InOctets, row.OutOctets), |a| (a.received, a.sent));
            self.adapters.push(Adapter { luid, received, sent });
        }
        // SAFETY: allocated by GetIfTable2.
        unsafe { (self.free)(table.cast()) };
    }

    /// Bytes per second (down, up) since the previous call.
    pub fn sample(&mut self) -> Option<(f64, f64)> {
        if self.searched.is_none_or(|at| at.elapsed() >= SEARCH_INTERVAL) {
            self.search();
        }
        let seconds = self.sampled.elapsed().as_secs_f64();
        if seconds < 0.05 {
            return None;
        }
        self.sampled = Instant::now();
        let (mut down, mut up) = (0, 0);
        for adapter in &mut self.adapters {
            let mut row = MIB_IF_ROW2 { InterfaceLuid: NET_LUID_LH { Value: adapter.luid }, ..Default::default() };
            // SAFETY: the row names the adapter by its LUID.
            if unsafe { (self.row)(&mut row) } != 0 {
                continue;
            }
            // Counters start again at 0 when an adapter is reset.
            down += row.InOctets.saturating_sub(adapter.received);
            up += row.OutOctets.saturating_sub(adapter.sent);
            (adapter.received, adapter.sent) = (row.InOctets, row.OutOctets);
        }
        Some((down as f64 / seconds, up as f64 / seconds))
    }
}

fn is_physical(row: &MIB_IF_ROW2) -> bool {
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;
    row.OperStatus == IfOperStatusUp
        && row.InterfaceAndOperStatusFlags._bitfield & (HARDWARE | FILTER) == HARDWARE
        && row.Type != LOOPBACK
        && row.Type != TUNNEL
}
