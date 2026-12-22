//! Poison-recovering lock access for the kernel and the app.
//!
//! A panic while a lock is held poisons it. These locks guard caches, settings and
//! timeline state that stay usable after a panicking reader or writer, so every call
//! site recovers the guard instead of propagating the panic. The traits replace the
//! inline `.lock().unwrap_or_else(|e| e.into_inner())` spelling; behavior is identical.
//!
//! The plugin uses `hifishifter_plugin_core::sync::MutexExt` instead, which adds lock
//! ranks and slow-wait reporting.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub trait MutexExt<T: ?Sized> {
    /// Locks the mutex, recovering the guard if a previous holder panicked.
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> MutexExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub trait RwLockExt<T: ?Sized> {
    /// Takes a read guard, recovering it if a previous writer panicked.
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T>;
    /// Takes a write guard, recovering it if a previous holder panicked.
    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> RwLockExt<T> for RwLock<T> {
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::{MutexExt, RwLockExt};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex, RwLock};

    // A stretch job that panics while holding the inflight set must not leave its key
    // stuck there: the next holder recovers the guard and sees the data as it was left.
    #[test]
    fn poisoned_mutex_recovers_with_its_data() {
        let inflight = Arc::new(Mutex::new(HashSet::from(["clip-a", "clip-b"])));
        let held = Arc::clone(&inflight);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("stretch job panicked while holding the lock");
        })
        .join();
        assert!(inflight.is_poisoned());

        assert!(inflight.lock_or_recover().remove("clip-a"));
        assert_eq!(*inflight.lock_or_recover(), HashSet::from(["clip-b"]));
    }

    #[test]
    fn poisoned_rwlock_recovers_for_readers_and_writers() {
        let settings = Arc::new(RwLock::new(vec![1, 2]));
        let held = Arc::clone(&settings);
        let _ = std::thread::spawn(move || {
            let mut guard = held.write().unwrap();
            guard.push(3);
            panic!("writer panicked mid-update");
        })
        .join();
        assert!(settings.is_poisoned());

        assert_eq!(*settings.read_or_recover(), vec![1, 2, 3]);
        settings.write_or_recover().push(4);
        assert_eq!(*settings.read_or_recover(), vec![1, 2, 3, 4]);
    }
}
