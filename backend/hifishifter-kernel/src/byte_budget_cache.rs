//! Byte-budgeted LRU cache for PCM data (wraps `lru::LruCache`; least-recently-used entries are
//! evicted once the estimated total exceeds the budget; default 1 GB desktop / 160 MB mobile,
//! overridable via `HIFISHIFTER_PCM_CACHE_BUDGET_MB`).
//!
//! Design notes: docs/backend/hifishifter-kernel/byte_budget_cache.md

use lru::LruCache;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};

pub const DESKTOP_DEFAULT_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;

/// Default budget for the mobile form (160 MB), a hard mobile memory constraint rather than a
/// ratio of the desktop value (see the docs page). A smaller cache never changes correctness:
/// entries are evicted earlier and recomputed on demand.
pub const MOBILE_DEFAULT_BUDGET_BYTES: u64 = 160 * 1024 * 1024;

/// Process-wide default budget. A runtime setting, not `cfg(target_os)`: the kernel is
/// device-agnostic, so the host declares it once at startup via [`set_default_budget_bytes`].
static DEFAULT_BUDGET_BYTES: AtomicU64 = AtomicU64::new(DESKTOP_DEFAULT_BUDGET_BYTES);

pub fn set_default_budget_bytes(bytes: u64) {
    if bytes > 0 {
        DEFAULT_BUDGET_BYTES.store(bytes, Ordering::Relaxed);
    }
}

pub fn default_budget_bytes() -> u64 {
    DEFAULT_BUDGET_BYTES.load(Ordering::Relaxed)
}

pub fn env_cache_budget_bytes() -> u64 {
    let fallback_mb = (default_budget_bytes() / (1024 * 1024)).max(1);
    let mb = std::env::var("HIFISHIFTER_PCM_CACHE_BUDGET_MB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(fallback_mb);
    mb.saturating_mul(1024 * 1024)
}

/// A byte-budgeted LRU cache.
///
/// Each entry has an associated byte weight. When inserting causes total bytes
/// to exceed `budget_bytes`, LRU entries are evicted until under budget.
pub struct ByteBudgetCache<K: Eq + std::hash::Hash + Clone, V> {
    inner: LruCache<K, (V, u64)>,
    total_bytes: u64,
    budget_bytes: u64,
    is_pinned: Option<fn(&K, &V) -> bool>,
}

impl<K: Eq + std::hash::Hash + Clone, V> ByteBudgetCache<K, V> {
    pub fn new(capacity: usize, budget_bytes: u64) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).unwrap();
        Self {
            inner: LruCache::new(cap),
            total_bytes: 0,
            budget_bytes: budget_bytes.max(1),
            is_pinned: None,
        }
    }

    pub fn from_env(capacity: usize) -> Self {
        Self::new(capacity, env_cache_budget_bytes())
    }

    /// Set the "in use" (pinned) predicate: entries it flags are never evicted.
    ///
    /// Cache entries share an `Arc` with the engine snapshot (see `ResampledStereo::pcm`):
    /// evicting PCM that is still playing lowers the accounted bytes without freeing memory,
    /// and the next snapshot rebuild would decode a second copy. `Arc::strong_count > 1`
    /// marks "in use" (same pin semantics as `WaveformPeakCache`).
    pub fn with_pin(mut self, is_pinned: fn(&K, &V) -> bool) -> Self {
        self.is_pinned = Some(is_pinned);
        self
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.inner.get(key).map(|(v, _)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.inner.get_mut(key).map(|(v, _)| v)
    }

    /// Insert an entry with its byte weight.
    ///
    /// If the entry already exists, it is updated (old weight is subtracted).
    /// After insertion, if total bytes exceeds budget, LRU entries are evicted —
    /// but never the entry that was just inserted, and never a pinned entry.
    pub fn insert(&mut self, key: K, value: V, weight_bytes: u64) {
        // `push` (not `put`) returns the displaced entry (the old one for an existing key, or
        // the LRU victim at the entry-capacity limit); its weight MUST be subtracted, or
        // "ghost bytes" accumulate and the budget check eventually empties the cache.
        // Remember the just-inserted key: it sits at the MRU end, and if every older entry is
        // pinned it would be the only candidate and be evicted at once, violating "never evict
        // the entry just inserted". The cache is a soft limit; exceeding the budget is fine.
        let inserted_key = key.clone();
        let displaced = self.inner.push(key, (value, weight_bytes));
        if let Some((_, (_, displaced_weight))) = displaced {
            self.total_bytes = self.total_bytes.saturating_sub(displaced_weight);
        }
        self.total_bytes = self.total_bytes.saturating_add(weight_bytes);

        // Evict LRU entries until under budget.
        //
        // Two required exceptions (the budget is a soft limit):
        // 1. Never evict the entry just inserted: the `len() > 1` gate keeps an entry larger
        //    than the whole budget (e.g. 1 h of stereo PCM ~1.18 GiB) from evicting itself on
        //    insert, which would re-decode on every `update_timeline` and skip the clip on a
        //    snapshot miss.
        // 2. Never evict pinned (in-use) entries: see `with_pin`.
        while self.total_bytes > self.budget_bytes && self.inner.len() > 1 {
            let victim = {
                let pinned = &self.is_pinned;
                self.inner
                    .iter()
                    .rev() // search from the LRU end
                    .find(|(k, (v, _))| {
                        // Skip the just-inserted entry (see above) and all in-use entries.
                        **k != inserted_key && !matches!(pinned, Some(is_pinned) if is_pinned(k, v))
                    })
                    .map(|(k, _)| k.clone())
            };
            let Some(victim) = victim else {
                // Everything is in use: keep it, better over budget than a duplicate decode.
                break;
            };
            if let Some((_, weight)) = self.inner.pop(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(weight);
            } else {
                break;
            }
        }
    }

    pub fn pop(&mut self, key: &K) -> Option<(V, u64)> {
        if let Some((value, weight)) = self.inner.pop(key) {
            self.total_bytes = self.total_bytes.saturating_sub(weight);
            Some((value, weight))
        } else {
            None
        }
    }

    pub fn invalidate_where(&mut self, mut predicate: impl FnMut(&K) -> bool) {
        let keys_to_remove: Vec<K> = self
            .inner
            .iter()
            .filter(|(k, _)| predicate(k))
            .map(|(k, _)| k.clone())
            .collect();

        for key in &keys_to_remove {
            if let Some((_, weight)) = self.inner.pop(key) {
                self.total_bytes = self.total_bytes.saturating_sub(weight);
            }
        }
    }

    pub fn clear(&mut self) {
        self.inner.clear();
        self.total_bytes = 0;
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.inner.contains(key)
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.inner.iter().map(|(k, (v, _))| (k, v))
    }

    pub fn ensure_capacity(&mut self, min_capacity: usize) {
        let new_cap = NonZeroUsize::new(min_capacity.max(1)).unwrap();
        if new_cap.get() > self.inner.cap().get() {
            self.inner.resize(new_cap);
        }
    }

    pub fn resize(&mut self, new_capacity: usize) {
        let new_cap = NonZeroUsize::new(new_capacity.max(1)).unwrap();
        self.inner.resize(new_cap);
        self.total_bytes = self.inner.iter().map(|(_, (_, w))| *w).sum();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_capacity_eviction_keeps_total_bytes_accurate() {
        let mut cache: ByteBudgetCache<u64, u64> = ByteBudgetCache::new(2, u64::MAX);

        cache.insert(1, 1, 100);
        cache.insert(2, 2, 100);
        assert_eq!(cache.total_bytes(), 200);

        cache.insert(3, 3, 100);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 200);

        let mut budgeted: ByteBudgetCache<u64, u64> = ByteBudgetCache::new(8, 250);
        for i in 0..8 {
            budgeted.insert(i, i, 100);
        }
        assert_eq!(budgeted.total_bytes(), 200);
        assert_eq!(budgeted.len(), 2);

        budgeted.insert(100, 100, 100);
        assert_eq!(budgeted.total_bytes(), 200);
        assert_eq!(budgeted.len(), 2);

        // Overwriting an existing key must not double-count its old weight:
        // {7:100, 100:100} + overwrite 100 with weight 50 → 100 + 50.
        budgeted.insert(100, 100, 50);
        assert_eq!(budgeted.total_bytes(), 150);
    }

    #[test]
    fn oversized_entry_survives_insert() {
        let mut cache: ByteBudgetCache<u64, u64> = ByteBudgetCache::new(8, 250);
        // 1000 bytes far exceeds the 250 budget: the old code evicted it on insert, so it
        // could never be fetched again (whole-file PCM of long audio is such an entry).
        cache.insert(1, 1, 1000);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(&1), Some(&1));
        assert_eq!(cache.total_bytes(), 1000);
    }

    #[test]
    fn just_inserted_entry_survives_when_all_others_are_pinned() {
        struct Item {
            pinned: bool,
        }
        // All old entries are pinned; the new one is unpinned and over budget. The old code
        // skipped every old entry and popped the just-inserted MRU key. The cache is a soft
        // limit, so the correct behaviour keeps the new entry (briefly over budget).
        let mut cache: ByteBudgetCache<u64, Item> =
            ByteBudgetCache::new(8, 250).with_pin(|_, v| v.pinned);
        cache.insert(1, Item { pinned: true }, 100);
        cache.insert(2, Item { pinned: true }, 100);
        cache.insert(3, Item { pinned: false }, 100); // 300 > 250

        assert!(cache.get(&3).is_some(), "刚插入的条目不得被逐出");
        assert!(cache.get(&1).is_some(), "被 pin 的老条目仍在");
        assert!(cache.get(&2).is_some(), "被 pin 的老条目仍在");
        assert_eq!(cache.total_bytes(), 300);
    }

    #[test]
    fn pinned_entries_are_skipped_by_eviction() {
        struct Item {
            pinned: bool,
        }
        let mut cache: ByteBudgetCache<u64, Item> =
            ByteBudgetCache::new(8, 250).with_pin(|_, v| v.pinned);
        cache.insert(1, Item { pinned: true }, 100);
        cache.insert(2, Item { pinned: false }, 100);
        cache.insert(3, Item { pinned: true }, 100); // 300 > 250 -> eviction needed

        assert!(cache.get(&1).is_some(), "被 pin 的条目不得被逐出");
        assert!(cache.get(&3).is_some(), "被 pin 的条目不得被逐出");
        assert!(cache.get(&2).is_none(), "唯一未 pin 的条目应被逐出");
        assert_eq!(cache.total_bytes(), 200);
    }
}
