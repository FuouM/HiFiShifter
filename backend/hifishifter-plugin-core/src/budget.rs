//! Process-wide PCM budget shared by the source PCM and all retired renderer snapshots.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/budget.md

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Budget floor (the old fixed limit).
const MIN_LIMIT_BYTES: usize = 512 * 1024 * 1024;
/// Budget ceiling (keeps the limit sane on very large machines).
const MAX_LIMIT_BYTES: usize = 4 * 1024 * 1024 * 1024;

/// Total physical memory in bytes; `None` when unavailable (callers fall back to the floor).
fn physical_memory_bytes() -> Option<usize> {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: the struct is zero-initialised per the SDK and filled by the system; only
        // `ullTotalPhys` is read.
        unsafe {
            let mut status = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            if GlobalMemoryStatusEx(&mut status).is_err() {
                return None;
            }
            usize::try_from(status.ullTotalPhys).ok()
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: `hw.memsize` is a 64-bit integer; `bytes`/`len` describe a writable u64 and
        // no new value is set (null pointer, length 0).
        let rc = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut bytes).cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || bytes == 0 {
            return None;
        }
        usize::try_from(bytes).ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // SAFETY: `sysconf` only reads system constants and has no side effects.
        unsafe {
            let pages = libc::sysconf(libc::_SC_PHYS_PAGES);
            let page_size = libc::sysconf(libc::_SC_PAGESIZE);
            if pages <= 0 || page_size <= 0 {
                return None;
            }
            usize::try_from(pages)
                .ok()?
                .checked_mul(usize::try_from(page_size).ok()?)
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// PCM budget limit for this process.
fn adaptive_limit() -> usize {
    let override_mb = std::env::var("HIFISHIFTER_VST_PCM_BUDGET_MB")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok());
    limit_for(override_mb, physical_memory_bytes())
}

/// A positive `override_mb` wins (overflow saturates to the ceiling); otherwise a quarter of
/// physical memory, clamped to the floor/ceiling, or the floor when memory is unknown.
fn limit_for(override_mb: Option<u64>, physical: Option<usize>) -> usize {
    if let Some(mb) = override_mb.filter(|value| *value > 0) {
        return usize::try_from(mb)
            .ok()
            .and_then(|mb| mb.checked_mul(1024 * 1024))
            .unwrap_or(MAX_LIMIT_BYTES);
    }
    let Some(physical) = physical else {
        return MIN_LIMIT_BYTES;
    };
    (physical / 4).clamp(MIN_LIMIT_BYTES, MAX_LIMIT_BYTES)
}

#[derive(Debug)]
pub struct MemoryBudget {
    used: AtomicUsize,
    peak: AtomicUsize,
    limit: usize,
}
#[derive(Debug)]
pub struct Reservation {
    budget: Arc<MemoryBudget>,
    bytes: usize,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
impl Reservation {
    /// Hands part of a batch pre-check reservation to the real owner without charging twice;
    /// the remainder is refunded when the temporary working area is dropped.
    pub fn split_off(&mut self, bytes: usize) -> Option<Self> {
        self.bytes = self.bytes.checked_sub(bytes)?;
        Some(Self {
            budget: self.budget.clone(),
            bytes,
        })
    }
}
impl MemoryBudget {
    pub fn limit(&self) -> usize {
        self.limit
    }
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::Acquire)
    }
    /// Charges before allocating, so a failure never creates the large buffer; RAII release
    /// happens in the non-real-time owner's drop.
    pub fn reserve(self: &Arc<Self>, bytes: usize) -> Option<Reservation> {
        let previous = self
            .used
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes).filter(|total| *total <= self.limit)
            })
            .ok()?;
        self.peak.fetch_max(previous + bytes, Ordering::AcqRel);
        Some(Reservation {
            budget: self.clone(),
            bytes,
        })
    }
}
pub fn global_budget() -> &'static Arc<MemoryBudget> {
    static BUDGET: OnceLock<Arc<MemoryBudget>> = OnceLock::new();
    BUDGET.get_or_init(|| {
        Arc::new(MemoryBudget {
            used: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            limit: adaptive_limit(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: usize = 1024 * 1024 * 1024;

    /// A quarter of RAM within [512 MiB, 4 GiB]; unknown RAM uses the floor; a positive
    /// override wins even above the ceiling, zero is ignored.
    #[test]
    fn the_limit_follows_physical_memory_and_the_override() {
        assert_eq!(limit_for(None, Some(16 * GIB)), 4 * GIB);
        assert_eq!(limit_for(None, Some(8 * GIB)), 2 * GIB);
        assert_eq!(limit_for(None, Some(GIB)), MIN_LIMIT_BYTES);
        assert_eq!(limit_for(None, Some(64 * GIB)), MAX_LIMIT_BYTES);
        assert_eq!(limit_for(None, None), MIN_LIMIT_BYTES);
        assert_eq!(limit_for(Some(8192), Some(GIB)), 8 * GIB);
        assert_eq!(limit_for(Some(0), Some(8 * GIB)), 2 * GIB);
    }

    /// Every supported desktop OS reports physical memory (macOS used to fall back to the floor).
    #[cfg(any(windows, unix))]
    #[test]
    fn this_platform_reports_physical_memory() {
        assert!(physical_memory_bytes().is_some_and(|bytes| bytes >= 256 * 1024 * 1024));
    }
    /// Both holder kinds share the limit; releasing returns only its own share.
    #[test]
    fn shared_source_and_snapshot_reservations_cannot_exceed_the_budget() {
        let budget = Arc::new(MemoryBudget {
            used: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            limit: 16,
        });
        let source = budget.reserve(8).unwrap();
        let snapshot = budget.reserve(8).unwrap();
        assert!(budget.reserve(1).is_none());
        drop(source);
        assert!(budget.reserve(9).is_none());
        assert!(budget.reserve(8).is_some());
        drop(snapshot);
        assert_eq!(budget.used.load(Ordering::Acquire), 0);
    }
    /// After the pre-check reservation is handed to the final PCM only the real share
    /// remains; a failed split changes neither the remainder nor the global charge.
    #[test]
    fn batch_partition_preserves_peak_and_releases_temporary_working_bytes() {
        let budget = Arc::new(MemoryBudget {
            used: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            limit: 16,
        });
        let mut batch = budget.reserve(16).unwrap();
        let pcm = batch.split_off(8).unwrap();
        assert!(batch.split_off(9).is_none());
        assert_eq!(budget.used(), 16);
        assert_eq!(budget.peak(), 16);
        drop(batch);
        assert_eq!(budget.used(), 8);
        assert!(budget.reserve(9).is_none());
        drop(pcm);
        assert_eq!(budget.used(), 0);
    }
}
