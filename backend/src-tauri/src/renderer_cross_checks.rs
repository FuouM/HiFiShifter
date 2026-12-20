//! Consistency check between the export-side and preview-side curve samplers.
//!
//! Design notes: docs/backend/src-tauri/renderer_cross_checks.md

/// Preview and export must agree: the kernel's `renderer::chain` sampler (export) and
/// `audio_engine::mix` (preview) give the same value for the same curve and time, including
/// out-of-range sections. The export sampler takes absolute seconds; the mixer takes `abs_frame`
/// (an absolute sample index), so both inputs are derived from one absolute-seconds value.
#[test]
fn sample_curve_agrees_with_preview_mixer() {
    let fp = 5.0;
    let sr = 44_100u32;
    let curves: Vec<Option<Vec<f32>>> = vec![
        // Non-default last value: best at exposing hold-last vs default disagreement
        Some(vec![0.0, 0.25, 0.5]),
        // Single point
        Some(vec![0.75]),
        // All default values
        Some(vec![1.0, 1.0, 1.0]),
        // Zero last point
        Some(vec![1.0, 0.0]),
        None,
        Some(vec![]),
    ];

    // Inside the curve, at the last point, after it, and far away (unit: curve frames)
    for &curve_frame in &[0.0f64, 1.0, 2.0, 3.0, 4.0, 10.0, 100.0, 10_000.0] {
        let abs_sec = curve_frame * fp / 1000.0;
        // Same instant as an absolute sample index (rounded to the nearest sample)
        let abs_frame = (abs_sec * sr as f64).round() as u64;

        for curve in &curves {
            let export = hifishifter_kernel::renderer::chain::sample_curve_at_abs_sec(
                curve.as_deref(),
                abs_sec,
                fp,
                1.0,
            );
            let preview = crate::audio_engine::mix::sample_automation_curve(
                curve.as_deref(),
                abs_frame,
                sr,
                fp,
                1.0,
            );
            assert!(
                (export - preview).abs() < 1e-3,
                "preview/export disagree at {abs_sec}s (frame {abs_frame}) \
                     for curve {curve:?}: preview={preview}, export={export}"
            );
        }
    }
}
