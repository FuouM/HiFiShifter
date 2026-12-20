use super::{
    compute_param_hash, compute_rendered_clip_hash, compute_rendered_clip_hash_excluding,
    get_latest_rendered_pcm, global_rendered_clip_cache, HashExclusions, RenderedClipCacheEntry,
    RenderedClipCacheKey, RenderedClipHashInput,
};
use crate::sync::MutexExt;

// Runtime stretch settings are process-global and mixed into the render key: key tests hold
// the read lock, tests that write the global hold the write lock. See
// `crate::render_key::test_locks` for the lock and the full rationale.
use crate::render_key::test_locks::{lock_stretch_global_read, lock_stretch_global_write};

/// Test fixture holding all by-value inputs, so assertions can build hash inputs per field variant.
struct Fixture {
    pitch_edit: Vec<f32>,
    pitch_orig: Vec<f32>,
    extra_curves: std::collections::HashMap<String, Vec<f32>>,
    extra_params: std::collections::HashMap<String, f64>,
    formant_morph: Option<crate::state::ClipFormantMorph>,
    input_pitch_curve: Option<Vec<f32>>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            pitch_edit: vec![60.0, 61.0, 62.0],
            pitch_orig: vec![64.0, 65.0, 66.0],
            extra_curves: std::collections::HashMap::new(),
            extra_params: std::collections::HashMap::new(),
            formant_morph: None,
            input_pitch_curve: None,
        }
    }

    fn input(&self) -> RenderedClipHashInput<'_> {
        RenderedClipHashInput {
            clip_id: "clip-1",
            source_path: "demo.wav",
            source_file_mtime: None,
            source_file_fingerprint: None,
            active_take_id: None,
            renderer_id: "nsf_hifigan_onnx",
            start_frame: 0,
            end_frame: 48_000,
            sample_rate: 48_000,
            playback_rate: 1.0,
            reversed: false,
            loop_enabled: false,
            channel_mode: 0,
            source_range_q: (0, 1_000),
            pitch_edit: &self.pitch_edit,
            pitch_orig: Some(&self.pitch_orig),
            frame_period_ms: 5.0,
            extra_curves: &self.extra_curves,
            extra_params: &self.extra_params,
            formant_morph: self.formant_morph.as_ref(),
            input_pitch_curve: self.input_pitch_curve.as_deref(),
            compose_enabled: true,
            scale_signature: "",
            source_file_size: None,
        }
    }

    fn hash(&self) -> u64 {
        compute_rendered_clip_hash(&self.input())
    }
}

#[test]
fn rendered_clip_hash_changes_when_formant_morph_changes() {
    let _stretch = lock_stretch_global_read();
    let mut fixture = Fixture::new();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    let hash_a = fixture.hash();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 900.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    assert_ne!(hash_a, fixture.hash());
}

/// The clip-level hash must also see the hold-last tail value: when the clip window lies wholly
/// after the curve end, rendering still uses it (a slice-empty bug let a changed tail hit the
/// disk cache).
#[test]
fn rendered_clip_hash_includes_the_held_last_value_when_the_window_lies_past_the_curve() {
    let _stretch = lock_stretch_global_read();
    let mut fixture = Fixture::new();
    // Curve sampled at frame_period_ms=5 ms: 40 points = 0.2 s; window moved to [2 s, 3 s).
    fixture
        .extra_curves
        .insert("hifigan_tension".into(), vec![0.0; 40]);
    let mut input = fixture.input();
    input.start_frame = 48_000 * 2;
    input.end_frame = 48_000 * 3;
    let hash_a = compute_rendered_clip_hash(&input);

    fixture.extra_curves.insert("hifigan_tension".into(), {
        let mut v = vec![0.0f32; 39];
        v.push(80.0);
        v
    });
    let mut input = fixture.input();
    input.start_frame = 48_000 * 2;
    input.end_frame = 48_000 * 3;
    assert_ne!(
        hash_a,
        compute_rendered_clip_hash(&input),
        "the held last value drives the whole-clip render; editing it MUST invalidate"
    );
}

#[test]
fn rendered_clip_hash_changes_when_reversed_changes() {
    let _stretch = lock_stretch_global_read();
    // Reverse playback yields completely different PCM for the same window; missing it would
    // let the reverse switch hit an old render.
    let fixture = Fixture::new();
    let forward = fixture.hash();
    let mut input = fixture.input();
    input.reversed = true;
    let reversed = compute_rendered_clip_hash(&input);
    assert_ne!(forward, reversed);
}

#[test]
fn rendered_clip_hash_changes_when_source_identity_changes() {
    let _stretch = lock_stretch_global_read();
    // Source fingerprint / active take: the persisted cache must tell "same path, different
    // content" and "same clip, different take" apart.
    let fixture = Fixture::new();
    let base = fixture.hash();

    let mut with_fingerprint = fixture.input();
    with_fingerprint.source_file_fingerprint = Some(0x1122_3344_5566_7788);
    assert_ne!(base, compute_rendered_clip_hash(&with_fingerprint));

    let mut with_mtime = fixture.input();
    with_mtime.source_file_mtime = Some(1_700_000_000);
    assert_ne!(base, compute_rendered_clip_hash(&with_mtime));

    let mut with_take = fixture.input();
    with_take.active_take_id = Some("take-2");
    assert_ne!(base, compute_rendered_clip_hash(&with_take));
}

#[test]
fn rendered_clip_hash_changes_when_pitch_orig_changes() {
    let _stretch = lock_stretch_global_read();
    // pitch_orig is part of the render input (with pitch_edit it decides pitch); re-analysis can
    // leave pitch_edit unchanged, so hashing pitch_edit alone would hit old renders.
    let mut fixture = Fixture::new();
    let base = fixture.hash();
    fixture.pitch_orig[1] = 72.0;
    assert_ne!(base, fixture.hash());
}

/// Exclusion semantics: excluding an item must really change the hash, and non-excluded items
/// must not affect the result (precondition for trustworthy attribution diagnostics).
#[test]
fn exclusion_variants_isolate_their_own_input() {
    let _stretch = lock_stretch_global_read();
    // The fixture leaves the input pitch curve and source identity unset, but they are diagnostic
    // candidates: set them, or "hash unchanged after exclusion" would test nothing.
    let mut fixture = Fixture::new();
    fixture.input_pitch_curve = Some(vec![67.0, 68.0]);
    let mut input = fixture.input();
    input.source_file_mtime = Some(1_700_000_000);
    input.source_file_fingerprint = Some(0x1122_3344_5566_7788);
    input.source_file_size = Some(4_194_304);

    let base = compute_rendered_clip_hash(&input);

    // Every candidate exclusion yields a hash different from the full one (the item is mixed in).
    for (label, exclusions) in HashExclusions::DIAGNOSTIC_CANDIDATES {
        assert_ne!(
            base,
            compute_rendered_clip_hash_excluding(&input, exclusions),
            "排除 {label} 后哈希未变化，说明该字段根本没进键"
        );
    }

    // The full variant must equal `compute_rendered_clip_hash` (single implementation).
    assert_eq!(
        base,
        compute_rendered_clip_hash_excluding(&input, HashExclusions::NONE)
    );

    // Exclusions are independent per item: after changing pitch_orig, the "exclude pitch_orig"
    // variant must stay unchanged (this is how attribution finds the drifted field).
    let mut drifted = Fixture::new();
    drifted.pitch_orig[1] = 72.0;
    drifted.input_pitch_curve = fixture.input_pitch_curve.clone();
    let mut drifted_input = drifted.input();
    drifted_input.source_file_mtime = input.source_file_mtime;
    drifted_input.source_file_fingerprint = input.source_file_fingerprint;
    drifted_input.source_file_size = input.source_file_size;

    let exclude_pitch_orig = HashExclusions {
        pitch_orig: true,
        ..HashExclusions::NONE
    };
    assert_eq!(
        compute_rendered_clip_hash_excluding(&input, exclude_pitch_orig),
        compute_rendered_clip_hash_excluding(&drifted_input, exclude_pitch_orig),
        "排除 pitch_orig 后，pitch_orig 的漂移不应再影响哈希"
    );
    // While excluding other fields, the pitch_orig drift stays visible.
    let exclude_source = HashExclusions {
        source_identity: true,
        ..HashExclusions::NONE
    };
    assert_ne!(
        compute_rendered_clip_hash_excluding(&input, exclude_source),
        compute_rendered_clip_hash_excluding(&drifted_input, exclude_source)
    );
}

/// Source identity exclusion: mtime / fingerprint / size must all be excluded together.
#[test]
fn source_identity_exclusion_covers_mtime_fingerprint_and_size() {
    let _stretch = lock_stretch_global_read();
    let fixture = Fixture::new();
    let exclusions = HashExclusions {
        source_identity: true,
        ..HashExclusions::NONE
    };
    let base = compute_rendered_clip_hash_excluding(&fixture.input(), exclusions);

    for mutate in [
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_mtime = Some(1)),
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_fingerprint = Some(7)),
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_size = Some(9)),
    ] {
        let mut input = fixture.input();
        mutate(&mut input);
        assert_eq!(
            base,
            compute_rendered_clip_hash_excluding(&input, exclusions),
            "源身份的任一维度被排除后都不应再影响哈希"
        );
    }
}

#[test]
fn rendered_clip_hash_changes_when_playback_rate_changes() {
    let _stretch = lock_stretch_global_read();
    let fixture = Fixture::new();
    let base = fixture.hash();
    let mut input = fixture.input();
    input.playback_rate = 0.75;
    assert_ne!(base, compute_rendered_clip_hash(&input));
}

#[test]
fn rendered_clip_hash_changes_when_loop_or_source_range_changes() {
    let _stretch = lock_stretch_global_read();
    // Loop and the source window (trim/split anchors) change the render input; either change
    // must invalidate the render cache.
    let fixture = Fixture::new();
    let base = fixture.hash();

    let mut looped = fixture.input();
    looped.loop_enabled = true;
    assert_ne!(base, compute_rendered_clip_hash(&looped));

    let mut trimmed = fixture.input();
    trimmed.source_range_q = (500, 1_000);
    assert_ne!(base, compute_rendered_clip_hash(&trimmed));
}

#[test]
fn rendered_clip_hash_follows_stretch_settings() {
    let _stretch = lock_stretch_global_write();
    // Render output depends on the stretch mode (Mel Stretch internal vs external pre-stretch);
    // the breath noise stem follows the external algorithm. Any switch must invalidate the cache.
    use crate::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};
    let fixture = Fixture::new();
    let base = || fixture.hash();

    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, true, None, None);
    let mel_on_signalsmith = base();
    update_runtime_stretch_settings(UserStretchAlgorithm::Soundtouch, true, None, None);
    let mel_on_soundtouch = base();
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);
    let mel_off = base();

    // Restore defaults so other tests are unaffected
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, true, None, None);

    assert_ne!(mel_on_signalsmith, mel_on_soundtouch);
    assert_ne!(mel_on_signalsmith, mel_off);
}

#[test]
fn rendered_clip_hash_is_stable_under_subquantum_formant_jitter() {
    let _stretch = lock_stretch_global_read();
    // Quantization: f1/f2 in 0.1 Hz steps, strength in 0.001 steps. Float jitter below that
    // (round trips / serde / state rebuilds) must not change the hash, or RenderedClipCache would
    // see false invalidations.
    let mut fixture = Fixture::new();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    let base = fixture.hash();

    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        // Jitter far below the quantization step (0.001 Hz << 0.1 Hz, 0.0001 << 0.001)
        target_f1_hz: 700.0 + 1e-6,
        target_f2_hz: 1_400.0 - 5e-6,
        strength: 0.55 + 1e-7,
        enabled: true,
    });

    assert_eq!(base, fixture.hash());
}

// -- extra_curves must be sliced by frame range (edit locality regression) --

/// A curve change **outside the query range** must not change the hash. Regression: whole
/// `extra_curves` used to be hashed, so any small edit invalidated every chunk and the clip was
/// re-inferred entirely; with slicing only intersecting chunks are invalidated.
#[test]
fn curve_edits_outside_the_range_do_not_change_the_hash() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    // Curve sampled at frame_period_ms=5 ms: index i = 5*i ms. Range [0 s, 1 s) covers 0..200.
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            0,
            44_100, // 0..1s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let mut a = vec![0.0f32; 400];
    let mut b = a.clone();
    // Change at index 300 (= 1.5 s, outside the range)
    b[300] = 80.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "an edit outside the queried range must NOT invalidate this chunk"
    );

    // Change at index 100 (= 0.5 s, inside the range) => must invalidate
    a[100] = 80.0;
    assert_ne!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "an edit inside the queried range MUST invalidate this chunk"
    );
}

/// The tail value of a hold-last curve acts on audio past the curve end, so changing it must
/// invalidate those windows. Regression: the slice was empty, the tail never reached the hash.
#[test]
fn editing_the_last_value_of_a_hold_last_curve_invalidates_windows_past_its_end() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    // Curve sampled at 5 ms: 40 points = 0.2 s. Window [1 s, 2 s) lies wholly past the end, so
    // rendering holds the tail value.
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            44_100, // 1s
            44_100 * 2,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![0.0f32; 40];
    let mut b = a.clone();
    b[39] = 80.0; // tail value
    assert_ne!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "the held last value drives windows past the curve end; editing it MUST invalidate"
    );

    // A window past the end renders from the tail value only: other points must not invalidate it.
    let mut c = a.clone();
    c[10] = 80.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&c),
        "a non-final point does not affect windows entirely past the curve end"
    );
}

/// A FallToDefault curve (formant) reads the default past its end: a tail change must not
/// invalidate windows past the end (they never read the curve).
#[test]
fn a_fall_to_default_curve_keeps_windows_past_its_end_on_the_same_hash() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("formant_shift_cents", curve)];
        compute_param_hash(
            "clip-x",
            44_100,
            44_100 * 2,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![0.0f32; 40];
    let mut b = a.clone();
    b[39] = 359.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "past the curve end the formant shift falls back to 0; the last value must not invalidate"
    );
}

/// The hash of the same range must be stable (else the cache never hits).
#[test]
fn curve_hash_is_deterministic() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let curve = vec![10.0f32, 20.0, 30.0];
    let h = || {
        let extra = vec![("hifigan_tension", curve.as_slice())];
        compute_param_hash(
            "clip-x",
            0,
            44_100,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };
    assert_eq!(h(), h());
}

/// A curve shorter than the query range (user drew only the start) must not panic, and the
/// length difference must change the hash.
#[test]
fn curve_shorter_than_range_is_safe() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let hash = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            0,
            44_100 * 10,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };
    // Query range far beyond the end + very short curve: must not panic
    let _ = hash(&[]);
    let _ = hash(&[1.0]);
    assert_ne!(hash(&[]), hash(&[1.0]), "curve content must matter");
}

// -- pitch_orig index origin (clip-local vs timeline-absolute) --

/// A clip-local `pitch_orig` must convert the slice window by the declared origin. Regression:
/// slicing by absolute index shifted the window by the clip start, so chunks reading the edited
/// region still hit renders with a stale F0.
#[test]
fn a_clip_local_pitch_orig_is_sliced_relative_to_its_origin() {
    // Curve sampled at 5 ms: index i = clip-local 5*i ms. The clip sits at 2 s on the timeline;
    // the absolute window [2 s, 3 s) is clip-local [0 s, 1 s).
    let hash_with = |curve: &[f32], origin_sec: f64| {
        let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
            frame_period_ms: 5.0,
            pitch_orig: curve,
            pitch_edit: &[],
        };
        compute_param_hash(
            "clip-x",
            44_100 * 2, // absolute 2 s
            44_100 * 3, // absolute 3 s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            origin_sec,
            std::iter::empty::<(&str, &[f32])>(),
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![60.0f32; 600];
    let mut edited_inside = a.clone();
    // Change at clip-local 0.5 s (absolute 2.5 s, inside) => this chunk must invalidate.
    edited_inside[100] = 70.0;
    assert_ne!(
        hash_with(&a, 2.0),
        hash_with(&edited_inside, 2.0),
        "an edit inside the chunk's clip-local read window MUST invalidate"
    );

    let mut edited_outside = a.clone();
    // Change at clip-local 2.5 s (absolute 4.5 s, outside) => this chunk is unaffected.
    edited_outside[500] = 70.0;
    assert_eq!(
        hash_with(&a, 2.0),
        hash_with(&edited_outside, 2.0),
        "an edit outside the chunk's clip-local read window must not invalidate"
    );

    // Control: declared timeline-absolute (origin=0) the in-window point differs, pinning that
    // the origin really takes part in the conversion.
    assert_ne!(
        hash_with(&edited_inside, 2.0),
        hash_with(&edited_inside, 0.0),
        "the declared origin must change which curve region the window covers"
    );
}

/// When the clip is at least its own length from the timeline origin, slicing a local curve by
/// absolute index gives an always-empty slice; the local read window must still be covered.
#[test]
fn a_clip_far_from_the_origin_still_hashes_its_local_pitch_orig() {
    // Clip at 10 s on the timeline, 1 s long; the curve is 1 s (200 points @5 ms). Old code sliced
    // absolute [2000, 2200), past the curve end: always empty, no F0 change invalidated anything.
    let hash_with = |curve: &[f32]| {
        let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
            frame_period_ms: 5.0,
            pitch_orig: curve,
            pitch_edit: &[],
        };
        compute_param_hash(
            "clip-x",
            44_100 * 10, // absolute 10 s
            44_100 * 11, // absolute 11 s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            10.0, // clip-local origin
            std::iter::empty::<(&str, &[f32])>(),
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![60.0f32; 200];
    let mut b = a.clone();
    b[100] = 72.0; // clip-local 0.5 s: inside what this chunk (local [0 s, 1 s)) reads
    assert_ne!(
        hash_with(&a),
        hash_with(&b),
        "re-analysis changing the clip-local F0 MUST invalidate the chunk that reads it"
    );
}

/// The pad length guard must compare the actual length of `pcm_stereo`, not the declared
/// `frames` field (a mismatch would let a bad pad through and cause out-of-range reads).
#[test]
fn fallback_pad_rejects_entries_whose_declared_frames_lie() {
    use std::sync::Arc;

    let clip_id = "test-fallback-length-guard";
    let key = RenderedClipCacheKey {
        clip_id: clip_id.to_string(),
        param_hash: 0xDEAD_BEEF,
    };
    {
        let mut cache = global_rendered_clip_cache().lock_or_recover();
        cache.invalidate(clip_id);
        // Declares 100 frames, actually 50 frames (100 f32)
        cache.insert(
            key,
            RenderedClipCacheEntry {
                pcm_stereo: Arc::new(vec![0.1f32; 100]),
                breath_noise_stereo: None,
                frames: 100,
                sample_rate: 44_100,
                rendered_take_id: None,
            },
        );
    }

    // Declared value matches but the real length is short -> must reject
    assert!(
        get_latest_rendered_pcm(clip_id, None, Some(100)).is_none(),
        "an entry whose pcm length contradicts its declared frames must not be used as a pad"
    );
    // The real length (50 frames) is the trustworthy criterion
    assert!(get_latest_rendered_pcm(clip_id, None, Some(50)).is_some());

    let mut cache = global_rendered_clip_cache().lock_or_recover();
    cache.invalidate(clip_id);
}
