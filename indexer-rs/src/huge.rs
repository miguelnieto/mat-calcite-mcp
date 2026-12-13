//! Huge pages for the big arrays. The graph walks read memory at random over gigabytes; with 4 KB pages most of those
//! reads also miss the TLB and walk the page tables, with 2 MB pages far fewer do. Linux gives a program's memory
//! huge pages when its transparent huge pages are `always`, or, when they are `madvise` (a common default), only
//! where the program asks with `madvise(MADV_HUGEPAGE)`, which this allocator does for every large allocation.

use std::alloc::{GlobalAlloc, Layout, System};

pub struct HugePages;

/// Allocations from this size on are asked to use huge pages.
#[cfg(target_os = "linux")]
const LARGE: usize = 4 << 20;

#[cfg(target_os = "linux")]
fn advise(p: *mut u8, size: usize) {
    const HUGE: usize = 2 << 20;
    const MADV_HUGEPAGE: i32 = 14;
    extern "C" {
        fn madvise(addr: *mut std::ffi::c_void, len: usize, advice: i32) -> i32;
    }
    if p.is_null() || size < LARGE || !wanted() {
        return;
    }
    // the whole huge pages inside the allocation
    let start = (p as usize).div_ceil(HUGE) * HUGE;
    let end = (p as usize + size) / HUGE * HUGE;
    if end > start {
        // SAFETY: advice on memory this allocation owns; a failure only means small pages
        unsafe {
            madvise(start as *mut std::ffi::c_void, end - start, MADV_HUGEPAGE);
        }
    }
}

/// Huge pages unless HPROF_INDEXER_HUGE_PAGES=0.
#[cfg(target_os = "linux")]
fn wanted() -> bool {
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
    // 0 unknown, 1 yes, 2 no; read once (not with std::env, which may allocate, from inside the allocator)
    static WANTED: AtomicU8 = AtomicU8::new(0);
    match WANTED.load(Relaxed) {
        1 => true,
        2 => false,
        _ => {
            extern "C" {
                fn getenv(name: *const std::ffi::c_char) -> *const std::ffi::c_char;
            }
            // SAFETY: a NUL-terminated name; getenv's result is read before anything can change the environment
            let off = unsafe {
                let v = getenv(c"HPROF_INDEXER_HUGE_PAGES".as_ptr());
                !v.is_null() && *v == b'0' as std::ffi::c_char
            };
            WANTED.store(if off { 2 } else { 1 }, Relaxed);
            !off
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn advise(_: *mut u8, _: usize) {}

// SAFETY: every call goes to the system allocator; the advice does not change what memory is whose.
unsafe impl GlobalAlloc for HugePages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        advise(p, layout.size());
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        advise(p, layout.size());
        p
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, layout, new_size) };
        advise(q, new_size);
        q
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
}
