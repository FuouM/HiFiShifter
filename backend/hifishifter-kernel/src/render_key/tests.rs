use super::*;
use crate::state::{ClipFormantMorph, TrackParamsState};
use crate::synth_clip_cache::compute_rendered_clip_hash;
use std::collections::HashMap;

const SR: u32 = 44_100;
const RENDERER: &str = "nsf_hifigan_onnx";
const SCALE: &str = "scale-signature";

/// Baseline clip with common values, shaped like the `pitch_editing` test fixture.
fn base_clip() -> Clip {
    Clip {
        loop_period_sec: None,
        id: "clip-a".to_string(),
        takes: vec![],
        active_take_id: Some("take-1".to_string()),
        clip_playback_rate: 1.0,
        track_id: "track-a".to_string(),
        name: "Clip".to_string(),
        start_sec: 0.0,
        length_sec: 2.0,
        color: "blue".to_string(),
        source_path: Some("a.wav".to_string()),
        source_path_relative: None,
        duration_sec: Some(2.0),
        duration_frames: None,
        source_sample_rate: Some(SR),
        source_file_mtime: Some(1_700_000_000),
        source_file_size: Some(123_456),
        source_file_fingerprint: Some(0xDEAD_BEEF),
        content_id: None,
        content_identity: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: 2.0,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        source_channels: None,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_curve: "sine".to_string(),
        fade_out_curve: "sine".to_string(),
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        group_id: None,
        midi_fill_gaps: false,
        midi_note_data: None,
        midi_take: None,
    }
}

/// Baseline params with two non-empty curves so empty slices do not hide field changes.
fn base_entry() -> TrackParamsState {
    let mut entry = TrackParamsState::default();
    entry.frame_period_ms = 5.0;
    entry.pitch_orig = vec![0.0, 1.0, 2.0, 3.0];
    entry.pitch_edit = vec![0.0, 1.0, 2.0, 3.0];
    entry
}

fn hash_of(clip: &Clip, entry: &TrackParamsState) -> u64 {
    let input = build_rendered_hash_input(clip, entry, RENDERER, SR, None, true, SCALE);
    compute_rendered_clip_hash(&input)
}

#[test]
fn identical_inputs_produce_identical_hash() {
    assert_eq!(
        hash_of(&base_clip(), &base_entry()),
        hash_of(&base_clip(), &base_entry())
    );
}

/// Key sensitivity: any input that affects the render result must change the hash. Each input is
/// pinned because a missed input makes different parameters share one cache entry (cross-parameter
/// mis-hit). Add a row here whenever a render input is added.
#[test]
fn every_render_input_changes_the_hash() {
    let base = hash_of(&base_clip(), &base_entry());

    macro_rules! assert_changes {
        ($label:expr, $hash:expr) => {
            assert_ne!(
                base, $hash,
                "渲染输入 `{}` 未进入键：缓存会跨参数误命中",
                $label
            );
        };
    }

    // -- clip side --
    let mut c = base_clip();
    c.id = "clip-b".to_string();
    assert_changes!("clip_id", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_path = Some("b.wav".to_string());
    assert_changes!("source_path", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_file_mtime = Some(1_700_000_001);
    assert_changes!("source_file_mtime", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_file_size = Some(999);
    assert_changes!("source_file_size", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_file_fingerprint = Some(0xFEED_FACE);
    assert_changes!("source_file_fingerprint", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.active_take_id = Some("take-2".to_string());
    assert_changes!("active_take_id", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.start_sec = 1.0;
    assert_changes!("start_sec(→start_frame)", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.length_sec = 3.0;
    assert_changes!("length_sec(→end_frame)", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.playback_rate = 1.5;
    assert_changes!("playback_rate", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.reversed = true;
    assert_changes!("reversed", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.loop_enabled = true;
    assert_changes!("loop_enabled", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.channel_mode = 2;
    assert_changes!("channel_mode", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_start_sec = 0.5;
    assert_changes!("source_start_sec", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.source_end_sec = 1.5;
    assert_changes!("source_end_sec", hash_of(&c, &base_entry()));

    let mut c = base_clip();
    c.formant_morph = Some(ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1_200.0,
        strength: 0.5,
    });
    assert_changes!("formant_morph", hash_of(&c, &base_entry()));

    // -- params side --
    let mut e = base_entry();
    e.pitch_edit[2] = 9.0;
    assert_changes!("pitch_edit", hash_of(&base_clip(), &e));

    let mut e = base_entry();
    e.pitch_orig[2] = 9.0;
    assert_changes!("pitch_orig", hash_of(&base_clip(), &e));

    let mut e = base_entry();
    e.frame_period_ms = 10.0;
    assert_changes!("frame_period_ms", hash_of(&base_clip(), &e));

    let mut e = base_entry();
    e.extra_curves = HashMap::from([("formant_shift_cents".to_string(), vec![0.0, 0.5])]);
    assert_changes!(
        "extra_curves(formant_shift_cents)",
        hash_of(&base_clip(), &e)
    );

    let mut e = base_entry();
    e.extra_params = HashMap::from([("breath_enabled".to_string(), 1.0)]);
    assert_changes!("extra_params", hash_of(&base_clip(), &e));

    // -- caller context --
    // `RenderedClipHashInput` borrows clip / entry; bind them to locals first or the return value
    // outlives the temporaries.
    let clip = base_clip();
    let entry = base_entry();

    let renderer_input =
        build_rendered_hash_input(&clip, &entry, "world_vocoder", SR, None, true, SCALE);
    assert_changes!("renderer_id", compute_rendered_clip_hash(&renderer_input));

    let other_sr = build_rendered_hash_input(&clip, &entry, RENDERER, 48_000, None, true, SCALE);
    assert_changes!("sample_rate", compute_rendered_clip_hash(&other_sr));

    let compose_off = build_rendered_hash_input(&clip, &entry, RENDERER, SR, None, false, SCALE);
    assert_changes!("compose_enabled", compute_rendered_clip_hash(&compose_off));

    let other_scale =
        build_rendered_hash_input(&clip, &entry, RENDERER, SR, None, true, "other-scale");
    assert_changes!("scale_signature", compute_rendered_clip_hash(&other_scale));

    let curve = [0.0f32, 0.25, 0.5];
    let with_curve =
        build_rendered_hash_input(&clip, &entry, RENDERER, SR, Some(&curve), true, SCALE);
    assert_changes!("input_pitch_curve", compute_rendered_clip_hash(&with_curve));
}

/// Inverse contract: inputs deliberately excluded from the key must stay out. `breath_gain` has
/// its own cache key (noise stem, see `synth_clip_cache::include_rendered_extra_curve`); adding it
/// here would force a full re-render for a breath-only tweak. `volume` / `pan` / `dyn` are applied
/// live at mix time and also stay out. `hifigan_tension` is not in this list: see
/// `tension_participates_in_the_key`.
#[test]
fn deliberately_excluded_inputs_stay_out_of_the_key() {
    let base = hash_of(&base_clip(), &base_entry());

    for excluded in [
        "breath_gain",
        // Common mix parameters: applied live, not baked into the render.
        "volume",
        "pan",
        "dyn",
    ] {
        let mut e = base_entry();
        e.extra_curves = HashMap::from([(excluded.to_string(), vec![0.0, 0.5])]);
        assert_eq!(
            base,
            hash_of(&base_clip(), &e),
            "`{excluded}` 必须留在渲染键外（它有独立缓存键或在混音阶段实时应用）"
        );
    }
}

/// Positive contract: `hifigan_tension` must take part in the render key. Tension is now a
/// vocoder-internal mel-domain operation with no post-process step; excluding it would silently
/// replay old audio after a tension edit, persisted across sessions by the disk cache.
#[test]
fn tension_participates_in_the_key() {
    let base = hash_of(&base_clip(), &base_entry());

    let mut e = base_entry();
    e.extra_curves = HashMap::from([("hifigan_tension".to_string(), vec![0.0, 50.0])]);
    assert_ne!(
        base,
        hash_of(&base_clip(), &e),
        "`hifigan_tension` 必须参与渲染键：它已不再是独立的渲染后处理"
    );
}

/// Positive contract: `hifigan_growl` must also take part in the render key. Growl changes the
/// waveform fed to the vocoder on the harmonic branch; otherwise editing the curve hits an old
/// render. Same class of input as tension.
#[test]
fn growl_participates_in_the_key() {
    let base = hash_of(&base_clip(), &base_entry());

    let mut e = base_entry();
    e.extra_curves = HashMap::from([("hifigan_growl".to_string(), vec![0.0, 50.0])]);
    assert_ne!(
        base,
        hash_of(&base_clip(), &e),
        "`hifigan_growl` 必须参与渲染键：它改变谐波支的波形"
    );
}

#[test]
fn invalid_playback_rate_falls_back_to_one() {
    let mut c = base_clip();
    c.playback_rate = 0.0;
    assert_eq!(clip_playback_rate(&c), 1.0);
    c.playback_rate = f32::NAN;
    assert_eq!(clip_playback_rate(&c), 1.0);
    c.playback_rate = -2.0;
    assert_eq!(clip_playback_rate(&c), 1.0);
    c.playback_rate = 0.5;
    assert_eq!(clip_playback_rate(&c), 0.5);
}
