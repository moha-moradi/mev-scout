//! Lightweight process metrics for bench examples.
//!
//! Heap counters are allocator-tracked (not OS RSS). CPU time uses native
//! process clocks when available and is reported as `None` otherwise. The
//! implementation is intentionally dependency-free so bench examples remain
//! reproducible from the workspace lockfile.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static CURRENT_HEAP: AtomicUsize = AtomicUsize::new(0);
static PEAK_HEAP: AtomicUsize = AtomicUsize::new(0);
static WINDOW_BASELINE: AtomicUsize = AtomicUsize::new(0);

struct TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let current = CURRENT_HEAP.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            update_peak(current);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
        CURRENT_HEAP.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = System.realloc(pointer, layout, new_size);
        if !next.is_null() {
            let before = CURRENT_HEAP.fetch_sub(layout.size(), Ordering::Relaxed);
            let current = before.saturating_sub(layout.size()) + new_size;
            CURRENT_HEAP.store(current, Ordering::Relaxed);
            update_peak(current);
        }
        next
    }
}

fn update_peak(current: usize) {
    let mut observed = PEAK_HEAP.load(Ordering::Relaxed);
    while observed < current {
        match PEAK_HEAP.compare_exchange_weak(
            observed,
            current,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(actual) => observed = actual,
        }
    }
}

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

/// Start a measurement window. The reported peak is relative to the heap
/// already live at this point, so a long-lived bench process does not leak
/// earlier allocations into a later backend result.
pub fn begin_window() {
    let current = CURRENT_HEAP.load(Ordering::Relaxed);
    WINDOW_BASELINE.store(current, Ordering::Relaxed);
    PEAK_HEAP.store(current, Ordering::Relaxed);
}

/// Peak additional heap allocated since `begin_window`.
pub fn peak_delta_bytes() -> usize {
    let baseline = WINDOW_BASELINE.load(Ordering::Relaxed);
    PEAK_HEAP.load(Ordering::Relaxed).saturating_sub(baseline)
}

#[cfg(unix)]
pub fn cpu_time_ms() -> Option<u128> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat.split_whitespace().collect();
    // /proc/self/stat fields are 1-based: utime=14, stime=15.
    let utime: u128 = fields.get(13)?.parse().ok()?;
    let stime: u128 = fields.get(14)?.parse().ok()?;
    // Linux USER_HZ is 100 on supported targets; this is a best-effort bench
    // metric, not an accounting-grade measurement.
    Some((utime + stime) * 10)
}

#[cfg(windows)]
pub fn cpu_time_ms() -> Option<u128> {
    use std::os::raw::c_void;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn ticks(&self) -> u128 {
            ((self.high as u128) << 32) | self.low as u128
        }
    }

    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetProcessTimes(
            process: Handle,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    // FILETIME ticks are 100 ns.
    Some((kernel.ticks() + user.ticks()) / 10_000)
}

#[cfg(not(any(unix, windows)))]
pub fn cpu_time_ms() -> Option<u128> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_tracks_current_window() {
        begin_window();
        let values: Vec<u8> = Vec::with_capacity(4096);
        assert!(peak_delta_bytes() >= 4096);
        drop(values);
        assert!(peak_delta_bytes() >= 4096);
    }
}
