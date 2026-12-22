//! Lets the publishing thread, not the audio callback, drop retired old values.
//!
//! Warning: the audio callback must never be the last holder of a retired `Arc` (the drop is
//! non-deterministic and would run on the real-time thread). The publisher keeps the last few
//! retired values for longer than one publish interval.
//!
//! Design notes: docs/backend/hifishifter-kernel/rt_retirement.md

/// Holds recently swapped-out references so the publishing thread runs the destructors.
pub struct RetirementKeeper<T> {
    retired: Vec<T>,
    keep: usize,
}

impl<T> RetirementKeeper<T> {
    /// `keep` = how many retired values are kept besides the current one (at least 1).
    pub fn new(keep: usize) -> Self {
        let keep = keep.max(1);
        Self {
            // Reserve `keep + 1`: in steady state `retire` never reallocates.
            retired: Vec::with_capacity(keep + 1),
            keep,
        }
    }

    /// Records a just-swapped-out value; the oldest value beyond `keep` is dropped on the calling
    /// thread.
    pub fn retire(&mut self, value: T) {
        if self.retired.len() >= self.keep {
            self.retired.remove(0);
        }
        self.retired.push(value);
    }

    /// Number currently held (diagnostics and tests).
    pub fn len(&self) -> usize {
        self.retired.len()
    }

    pub fn is_empty(&self) -> bool {
        self.retired.is_empty()
    }
}

impl<T> Default for RetirementKeeper<T> {
    fn default() -> Self {
        Self::new(2)
    }
}

#[cfg(test)]
mod tests {
    use super::RetirementKeeper;
    use std::sync::Arc;

    /// A retired value must not be released before the next publish, or the callback could still
    /// become the last holder.
    #[test]
    fn retired_values_outlive_the_next_publish() {
        let mut keeper: RetirementKeeper<Arc<u32>> = RetirementKeeper::new(2);
        let first = Arc::new(1);
        let second = Arc::new(2);

        keeper.retire(first.clone());
        assert_eq!(Arc::strong_count(&first), 2, "刚退休的值必须仍被暂存区持有");

        // One more retire still keeps the first (keep = 2).
        keeper.retire(second.clone());
        assert_eq!(Arc::strong_count(&first), 2);
        assert_eq!(Arc::strong_count(&second), 2);
    }

    /// The oldest value beyond `keep` is released on this thread (the point of the fix).
    #[test]
    fn eviction_releases_on_the_calling_thread() {
        let mut keeper: RetirementKeeper<Arc<u32>> = RetirementKeeper::new(2);
        let first = Arc::new(1);
        keeper.retire(first.clone());
        keeper.retire(Arc::new(2));
        keeper.retire(Arc::new(3)); // evicts the oldest, `first`

        assert_eq!(
            Arc::strong_count(&first),
            1,
            "被淘汰的旧值应当已在调用 retire 的线程上释放"
        );
        assert_eq!(keeper.len(), 2, "暂存数量恒不超过 keep");
    }

    /// `keep` is clamped to at least 1: passing 0 must not turn the keeper into "release now".
    #[test]
    fn keep_is_clamped_to_at_least_one() {
        let mut keeper: RetirementKeeper<Arc<u32>> = RetirementKeeper::new(0);
        let value = Arc::new(1);
        keeper.retire(value.clone());
        assert_eq!(Arc::strong_count(&value), 2);
    }
}
