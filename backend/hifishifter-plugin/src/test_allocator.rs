//! Test-only real-time allocation guard: counts only the current test thread, so concurrent
//! tests' setup and teardown are not disturbed.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

std::thread_local! {
    static OBSERVING: Cell<bool> = const { Cell::new(false) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
}
struct GuardedAllocator;
#[global_allocator]
static ALLOCATOR: GuardedAllocator = GuardedAllocator;

fn note() {
    let _ = OBSERVING.try_with(|flag| {
        if flag.get() {
            let _ = CALLS.try_with(|calls| calls.set(calls.get() + 1));
        }
    });
}
// SAFETY: each operation only counts, then delegates unchanged to the system allocator, so
// addresses, layouts and ownership are untouched.
unsafe impl GlobalAlloc for GuardedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller's `GlobalAlloc` contract is passed to `System` unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the valid layout is passed through unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        note();
        // SAFETY: pointer and original layout come from this allocator (really `System`).
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note();
        // SAFETY: valid realloc arguments are delegated unchanged.
        unsafe { System.realloc(pointer, layout, size) }
    }
}
pub fn begin() {
    CALLS.with(|calls| calls.set(0));
    OBSERVING.with(|flag| flag.set(true));
}
pub fn end() -> usize {
    OBSERVING.with(|flag| flag.set(false));
    CALLS.with(Cell::get)
}
