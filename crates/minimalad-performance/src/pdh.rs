//! Windows performance counters through pdh.dll, by their English names.

use minimalad_win32::wide;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};
use windows::core::PCWSTR;

use crate::native::Library;

const NO_CAP_100: u32 = 0x8000;

type Open = unsafe extern "system" fn(PCWSTR, usize, *mut PDH_HQUERY) -> u32;
type Add = unsafe extern "system" fn(PDH_HQUERY, PCWSTR, usize, *mut PDH_HCOUNTER) -> u32;
type Collect = unsafe extern "system" fn(PDH_HQUERY) -> u32;
type Value = unsafe extern "system" fn(PDH_HCOUNTER, u32, *mut u32, *mut PDH_FMT_COUNTERVALUE) -> u32;
type Values = unsafe extern "system" fn(PDH_HCOUNTER, u32, *mut u32, *mut u32, *mut PDH_FMT_COUNTERVALUE_ITEM_W) -> u32;

/// A set of counters that are read together.
pub struct Query {
    query: PDH_HQUERY,
    add: Add,
    collect: Collect,
    value: Value,
    values: Values,
    close: Collect,
    /// Reused by [`Query::each`].
    buffer: Vec<u64>,
    _library: Library,
}

#[derive(Clone, Copy)]
pub struct Counter(PDH_HCOUNTER);

impl Query {
    pub fn new() -> Option<Self> {
        let library = Library::system("pdh.dll")?;
        // SAFETY: the types above are the documented signatures; the pointers live as long as `_library`.
        unsafe {
            let open: Open = library.function(c"PdhOpenQueryW")?;
            let (add, collect) =
                (library.function(c"PdhAddEnglishCounterW")?, library.function(c"PdhCollectQueryData")?);
            let value = library.function(c"PdhGetFormattedCounterValue")?;
            let values = library.function(c"PdhGetFormattedCounterArrayW")?;
            let close = library.function(c"PdhCloseQuery")?;
            let mut query = PDH_HQUERY::default();
            (open(PCWSTR::null(), 0, &mut query) == 0).then_some(())?;
            Some(Self { query, add, collect, value, values, close, buffer: Vec::new(), _library: library })
        }
    }

    pub fn add(&mut self, path: &str) -> Option<Counter> {
        let (path, mut counter) = (wide(path), PDH_HCOUNTER::default());
        // SAFETY: the query is open and `path` is null-terminated.
        let status = unsafe { (self.add)(self.query, PCWSTR(path.as_ptr()), 0, &mut counter) };
        (status == 0).then_some(Counter(counter))
    }

    /// Reads all counters. Rates need two calls.
    pub fn collect(&mut self) -> bool {
        // SAFETY: the query is open.
        unsafe { (self.collect)(self.query) == 0 }
    }

    pub fn value(&self, counter: Counter) -> Option<f64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: the counter belongs to this open query; the type output is optional.
        let status =
            unsafe { (self.value)(counter.0, PDH_FMT_DOUBLE.0 | NO_CAP_100, std::ptr::null_mut(), &mut value) };
        if status == 0 { number(&value) } else { None }
    }

    /// Calls `visit` with the name and value of every instance. Returns false when they could not be read.
    pub fn each(&mut self, counter: Counter, mut visit: impl FnMut(&[u16], f64)) -> bool {
        for _ in 0..3 {
            let (mut size, mut count) = ((self.buffer.len() * 8) as u32, 0);
            let items = self.buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let format = PDH_FMT_DOUBLE.0 | NO_CAP_100;
            // SAFETY: `size` is the length of the buffer in bytes.
            let status = unsafe {
                let items = if size == 0 { std::ptr::null_mut() } else { items };
                (self.values)(counter.0, format, &mut size, &mut count, items)
            };
            if status == PDH_MORE_DATA {
                self.buffer = vec![0; (size as usize + 8192).div_ceil(8)];
                continue;
            }
            if status != 0 || self.buffer.is_empty() {
                return false;
            }
            // SAFETY: on success the buffer starts with `count` items, whose names lie in the same buffer.
            for item in unsafe { std::slice::from_raw_parts(items, count as usize) } {
                if let Some(value) = number(&item.FmtValue).filter(|_| !item.szName.is_null()) {
                    // SAFETY: as above, and the names are null-terminated.
                    visit(unsafe { item.szName.as_wide() }, value);
                }
            }
            return true;
        }
        false
    }
}

fn number(value: &PDH_FMT_COUNTERVALUE) -> Option<f64> {
    // 0 is valid data and 1 is new data.
    // SAFETY: every caller asks for the double format.
    let number = unsafe { value.Anonymous.doubleValue };
    (value.CStatus <= 1 && number.is_finite() && number >= 0.0).then_some(number)
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: opened by this value and closed once, before the library is unloaded.
        unsafe { (self.close)(self.query) };
    }
}
