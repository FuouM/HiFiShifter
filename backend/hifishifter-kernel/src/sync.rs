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
