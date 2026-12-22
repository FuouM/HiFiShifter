//! Render-time statistics: a zero-cost answer to "is this machine slow?".
//!
//! Design notes: docs/backend/src-tauri/commands/render_stats.md

use std::sync::Mutex;

/// Ring buffer capacity. 256 renders ~ one full render of a mid-sized project.
const CAPACITY: usize = 256;

static SAMPLES_MS: Mutex<Vec<f64>> = Mutex::new(Vec::new());

/// Records one real render time (ms). The oldest samples beyond capacity are dropped.
pub fn record_render_ms(elapsed_ms: f64) {
    if !elapsed_ms.is_finite() || elapsed_ms < 0.0 {
        return;
    }
    let Ok(mut samples) = SAMPLES_MS.lock() else {
        return;
    };
    if samples.len() >= CAPACITY {
        samples.remove(0);
    }
    samples.push(elapsed_ms);
}

/// Takes a percentile snapshot (for the diagnostics bundle).
///
/// @returns `samples` is the sample count; with too few samples `p50` / `p95` are `null`
///   (passing off 0 as "fast" would mislead troubleshooting).
pub fn snapshot() -> serde_json::Value {
    let samples: Vec<f64> = SAMPLES_MS
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    let mut sorted = samples.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let percentile = |p: f64| -> Option<f64> {
        if sorted.is_empty() {
            return None;
        }
        let index = ((sorted.len() as f64 - 1.0) * p).round() as usize;
        sorted.get(index).copied()
    };
    serde_json::json!({
        "samples": sorted.len(),
        "capacity": CAPACITY,
        "p50": percentile(0.50),
        "p95": percentile(0.95),
        "max": sorted.last().copied(),
    })
}

/// Test only: clears the samples.
#[cfg(test)]
pub fn reset_for_tests() {
    if let Ok(mut samples) = SAMPLES_MS.lock() {
        samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_ignore_empty_and_clamp_at_capacity() {
        reset_for_tests();
        let empty = snapshot();
        assert_eq!(empty["samples"], 0);
        assert!(empty["p50"].is_null());

        for value in 1..=300 {
            record_render_ms(value as f64);
        }
        let filled = snapshot();
        // Capacity is 256: only the latest 256 remain (45..=300).
        assert_eq!(filled["samples"], CAPACITY);
        assert_eq!(filled["max"], 300.0);
        // Percentiles are monotonic.
        let p50 = filled["p50"].as_f64().unwrap();
        let p95 = filled["p95"].as_f64().unwrap();
        assert!(p50 <= p95);
        assert!((45.0..=300.0).contains(&p50));
    }

    #[test]
    fn invalid_samples_are_dropped() {
        reset_for_tests();
        record_render_ms(f64::NAN);
        record_render_ms(-1.0);
        record_render_ms(f64::INFINITY);
        assert_eq!(snapshot()["samples"], 0);
    }
}
