//! A published value that audio threads read without allocating, locking or freeing.
//!
//! Why not `arc_swap::ArcSwap`: its `load` takes a debt slot from a per-thread node that is
//! heap-allocated on that thread's FIRST load, so the first `process()` on every new host audio
//! thread allocated once (and `warm_audio_caches` cannot warm a thread it does not run on).
//! This cell uses the counter protocol of `SnapshotPublisher`: a reader only bumps atomics, the
//! non-realtime writer retires old values and frees them once no reader holds them.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/rt_cell.md

use hifishifter_plugin_core::sync::MutexExt;
use std::ops::Deref;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Spin limit for `store` waiting for in-flight registrations (non-realtime threads only).
const RECLAIM_SPIN_LIMIT: u32 = 4096;

struct Entry<T> {
    /// Readers currently holding this value.
    readers: AtomicUsize,
    value: T,
}

pub(crate) struct RtCell<T> {
    /// Owns every published value that may still be read (current + retired with readers).
    retained: Mutex<Vec<Box<Entry<T>>>>,
    current: AtomicPtr<Entry<T>>,
    /// Readers between "load current pointer" and "register on that entry". `store` frees only
    /// when this is 0; the window is a few instructions.
    registering: AtomicUsize,
}

impl<T: Default> Default for RtCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> RtCell<T> {
    pub(crate) fn new(value: T) -> Self {
        let mut entry = Box::new(Entry {
            readers: AtomicUsize::new(0),
            value,
        });
        let pointer: *mut Entry<T> = &mut *entry;
        Self {
            retained: Mutex::new(vec![entry]),
            current: AtomicPtr::new(pointer),
            registering: AtomicUsize::new(0),
        }
    }

    /// Non-realtime thread: publishes `value` and frees retired values nobody reads.
    pub(crate) fn store(&self, value: T) {
        let mut retained = self.retained.lock_or_recover();
        let mut entry = Box::new(Entry {
            readers: AtomicUsize::new(0),
            value,
        });
        let pointer: *mut Entry<T> = &mut *entry;
        retained.push(entry);
        self.current.store(pointer, Ordering::SeqCst);
        // Wait (bounded) for readers that may have loaded the old pointer but not registered
        // yet; on timeout keep everything and leave the freeing to the next `store`.
        let mut spins = 0_u32;
        while self.registering.load(Ordering::SeqCst) != 0 {
            if spins >= RECLAIM_SPIN_LIMIT {
                return;
            }
            spins += 1;
            std::hint::spin_loop();
            if spins.is_multiple_of(64) {
                std::thread::yield_now();
            }
        }
        retained.retain(|entry| {
            std::ptr::eq(&**entry, pointer) || entry.readers.load(Ordering::SeqCst) != 0
        });
    }

    /// Audio thread: wait-free apart from three atomic RMWs; never allocates or frees.
    pub(crate) fn load(&self) -> RtGuard<'_, T> {
        self.registering.fetch_add(1, Ordering::SeqCst);
        let pointer = self.current.load(Ordering::SeqCst);
        // SAFETY: `current` is never null and points into a live Box in `retained`; it is not
        // freed while `registering` is nonzero, and the reader count taken here keeps it alive
        // afterwards.
        unsafe { (*pointer).readers.fetch_add(1, Ordering::SeqCst) };
        self.registering.fetch_sub(1, Ordering::SeqCst);
        RtGuard {
            entry: pointer,
            _cell: std::marker::PhantomData,
        }
    }
}

/// Keeps the value it registered on alive until dropped.
pub(crate) struct RtGuard<'a, T> {
    entry: *const Entry<T>,
    _cell: std::marker::PhantomData<&'a RtCell<T>>,
}

impl<T> Deref for RtGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the reader count taken in `load` keeps the entry alive while this guard lives.
        unsafe { &(*self.entry).value }
    }
}

impl<T> Drop for RtGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: `load` registered this entry; the guard drops once.
        unsafe { (*self.entry).readers.fetch_sub(1, Ordering::SeqCst) };
    }
}

// SAFETY: the raw pointers point into Boxes owned by `retained` and are only dereferenced under
// the reader-count protocol above; values are shared immutably across threads.
unsafe impl<T: Send + Sync> Send for RtCell<T> {}
unsafe impl<T: Send + Sync> Sync for RtCell<T> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_sees_latest_store_and_old_guard_stays_valid() {
        let cell = RtCell::new(String::from("a"));
        let old = cell.load();
        cell.store(String::from("b"));
        assert_eq!(&*old, "a");
        assert_eq!(&*cell.load(), "b");
        drop(old);
        cell.store(String::from("c"));
        assert_eq!(cell.retained.lock_or_recover().len(), 1);
    }

    #[test]
    fn first_load_on_a_fresh_thread_does_not_allocate() {
        let cell = std::sync::Arc::new(RtCell::new(vec![1_u8, 2, 3]));
        let reader = std::sync::Arc::clone(&cell);
        let calls = std::thread::spawn(move || {
            crate::test_allocator::begin();
            let guard = reader.load();
            let len = guard.len();
            drop(guard);
            let calls = crate::test_allocator::end();
            assert_eq!(len, 3);
            calls
        })
        .join()
        .unwrap();
        assert_eq!(calls, 0);
    }
}
