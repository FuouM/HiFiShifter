#[test]
fn sparse_pitch_edit_only_claims_its_own_range() {
    let mut pitch = vec![0.0f32; 400];
    pitch[100..120].fill(64.0);
    // 5 ms frames: 100..120 = 0.5 s..0.6 s
    assert!(any_user_edit_in_range(5.0, &pitch, 0.49, 0.61));
    assert!(!any_user_edit_in_range(5.0, &pitch, 0.0, 0.49));
    assert!(!any_user_edit_in_range(5.0, &pitch, 0.61, 1.0));
}

// These two items do not depend on the `vslib` feature: `processor_bakes_common_mix_curves` is
// unconditional and only the **variants** of `SynthPipelineKind` are feature-gated. They used
// to be wrongly gated on `feature = "vslib"`, which broke compilation of the whole test module
// in builds without vslib (the build mode without the vslib DLL).
use super::any_user_edit_in_range;
use super::processor_bakes_common_mix_curves;
use super::{
    active_child_formant_offset_config, build_clip_effective_formant_shift_curve,
    child_formant_offset_curve_key, common_pan_curve_for_clip, common_volume_curve_for_clip,
    does_clip_need_processor_render, extra_curve_for_clip, gate_hifigan_effect_curves,
    hifigan_formant_shift_active_for_clip, maybe_apply_pitch_edit_to_clip_segment,
    processor_should_handle_stretch, PitchEditAlgorithm,
};
use crate::state::SynthPipelineKind;
use crate::state::{Clip, PitchAnalysisAlgo, TimelineState, TrackParamsState};
use std::collections::HashMap;

/// An unknown algorithm is treated as the project default algorithm in the pitch edit chain too.
/// Regression: `Unknown` used to share the WORLD branch with `WorldDll`, silently switching to
/// the WORLD vocoder while the UI showed nsf-hifigan; the render chain and the pitch edit chain
/// must give one answer.
///
/// **Track settings must survive display synthesis all the way to the synthesis-side gate.**
/// The symptom was "breath / tension / growl have no effect at all": display synthesis wiped
/// `extra_params` to an empty table (`RootBaseline::display` with `..Default::default()`), so
/// `gate_hifigan_effect_curves` could not read `breath_enabled` and stripped all three curves,
/// and the decision side `hifigan_tension_active_for_clip` returned false too. Pinning only
/// the first half would silently fail in the second, so this asserts from "baseline carries the
/// settings" to "synthesis side does not strip, decision side judges active", then the converse
/// "without the switch all three disappear".
#[test]
fn a_composed_track_entry_keeps_the_separation_gate_open() {
    use crate::editor::param_authority::{
        compose_clip_params, compose_root_view, ParamAuthority, RootBaseline,
    };

    let mut base = RootBaseline {
        frame_period_ms: 5.0,
        pitch_orig: vec![60.0; 64],
        pitch_key: Some("pitch".into()),
        ready: true,
        revision: 1,
        ..Default::default()
    };
    base.extra_params
        .insert(crate::renderer::HIFIGAN_SEPARATION_PARAM_ID.into(), 1.0);

    // Draw a segment of each of the three gated curves (16 frames x 5 ms = 80 ms).
    let mut authority = ParamAuthority::default();
    for param in super::HIFIGAN_SEPARATION_GATED_CURVES {
        authority
            .write_range("root", param, 0, &[0.5; 16], &[true; 16], 1.0)
            .unwrap();
    }
    let view = compose_root_view("root", &authority, &base, 0);
    assert_eq!(
        view.params
            .extra_params
            .get(crate::renderer::HIFIGAN_SEPARATION_PARAM_ID),
        Some(&1.0),
        "显示合成丢了轨道设置"
    );

    // The renderer reads the clip-local array, which must carry the switch too.
    let mut clip = make_clip();
    clip.track_id = "root".to_string();
    clip.start_sec = 0.0;
    clip.length_sec = 0.08;
    let clip_params = compose_clip_params(&view, &clip, 5.0);
    assert_eq!(
        clip_params
            .extra_params
            .get(crate::renderer::HIFIGAN_SEPARATION_PARAM_ID),
        Some(&1.0),
        "clip 局部参数丢了轨道设置"
    );

    // Synthesis side: switch on, none of the three curves is stripped.
    let gated =
        gate_hifigan_effect_curves(&clip_params.extra_curves, &clip_params.extra_params, true);
    for param in super::HIFIGAN_SEPARATION_GATED_CURVES {
        assert!(gated.contains_key(param), "开关打开时 {param} 不得被剥离");
    }
    // Decision side: tension must be judged active inside the clip interval.
    assert!(
        super::hifigan_tension_active_for_clip(&clip_params, &clip, 0.0),
        "开关打开时张力必须参与渲染决策"
    );
    assert!(super::hifigan_growl_active_for_clip(
        &clip_params,
        &clip,
        0.0
    ));

    // Converse: with the switch absent all three curves disappear, the shape of the user report.
    let mut without = clip_params.clone();
    without.extra_params.clear();
    let stripped = gate_hifigan_effect_curves(&without.extra_curves, &without.extra_params, true);
    for param in super::HIFIGAN_SEPARATION_GATED_CURVES {
        assert!(
            !stripped.contains_key(param),
            "开关关闭时 {param} 必须被剥离"
        );
    }
    assert!(!super::hifigan_tension_active_for_clip(
        &without, &clip, 0.0
    ));
}

#[test]
fn unknown_track_algo_edits_with_the_default_algorithm() {
    assert_eq!(
        PitchEditAlgorithm::from_track_algo(&PitchAnalysisAlgo::Unknown),
        PitchEditAlgorithm::from_track_algo(&PitchAnalysisAlgo::default()),
        "未知算法与默认算法必须走同一条 pitch edit 链路"
    );
    assert_ne!(
        PitchEditAlgorithm::from_track_algo(&PitchAnalysisAlgo::Unknown),
        PitchEditAlgorithm::WorldVocoder,
        "未知算法不得落到 WORLD"
    );
}

/// Test fixture: a root track + a clip + an optional hand-drawn pitch curve.
fn timeline_with_curve(compose: bool, drawn: bool) -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    if let Some(track) = timeline.tracks.iter_mut().find(|t| t.id == root) {
        track.compose_enabled = compose;
        track.pitch_analysis_algo = PitchAnalysisAlgo::NsfHifiganOnnx;
    }
    let mut clip = make_clip();
    clip.track_id = root.clone();
    timeline.clips.push(clip);
    let mut entry = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    if drawn {
        entry.pitch_edit = vec![60.0; 64];
        entry.pitch_edit_user_modified = true;
    }
    timeline.params_by_root_track.insert(root.clone(), entry);
    (timeline, root)
}

/// **The render gate and "will analysis run" must agree**; a mismatch is a deadlock (the user
/// sees "drawn parameter lines have no effect").
///
/// The two used to be **independent conditions** and really disagreed: the gate waited through
/// its fallback predicate (`does_clip_need_processor_render`, true for hand-drawn curves) while
/// the scheduler only accepted compose/dyn, so no task would produce the original line and
/// rendering stayed pending with a never-converging status error. Both sides now share
/// [`crate::pitch_analysis::clip_jobs::clip_is_analysis_candidate`] and this test pins it: **every combination
/// the gate waits for must be run by the scheduler.**
#[test]
fn the_render_gate_and_the_analysis_scheduler_agree() {
    for compose in [false, true] {
        for drawn in [false, true] {
            let (timeline, root) = timeline_with_curve(compose, drawn);
            let waiting =
                crate::pitch_analysis::analysis::root_pitch_assembly_pending(&timeline, &root);
            let will_run = timeline.clips.iter().any(|clip| {
                crate::pitch_analysis::clip_jobs::clip_is_analysis_candidate(&timeline, clip, true)
            });
            if waiting {
                assert!(
                    will_run,
                    "门禁在等原线，调度侧就必须会跑（compose={compose}, drawn={drawn}）\
                         —— 否则是一次永不收敛的等待"
                );
            }
        }
    }
}

/// **Nobody may wait without FCPE and without dyn**: an unsatisfiable wait is worse than
/// degraded output (which at least plays the unprocessed audio).
#[test]
fn without_fcpe_nothing_waits_for_the_original_pitch_line() {
    let (timeline, _root) = timeline_with_curve(true, true);
    let clip = &timeline.clips[0];
    assert!(
        !crate::pitch_analysis::clip_jobs::clip_is_analysis_candidate(&timeline, clip, false),
        "没有可产出的数据 ⇒ 这个 clip 不该入选分析"
    );
    // The gate side uses the same function to judge "can it produce" (`pitch_analysis_can_run`),
    // so it does not wait either: one criterion, not two copies.
}

/// An imported target line must trigger processor rendering even when it equals the original
/// line frame by frame.
#[test]
fn an_imported_pitch_target_equal_to_the_original_still_needs_a_render() {
    let (mut timeline, root) = timeline_with_curve(true, false);
    let clip = timeline.clips[0].clone();
    {
        let entry = timeline.params_by_root_track.get_mut(&root).unwrap();
        entry.pitch_orig = vec![60.0; 64];
        entry.pitch_edit = vec![60.0; 64];
        entry.pitch_edit_user_modified = true;
    }
    assert!(
        does_clip_need_processor_render(&timeline, &clip, 0.0),
        "an explicit target equal to the analysis baseline must still render"
    );
}

fn make_clip() -> Clip {
    Clip {
        loop_period_sec: None,
        id: "clip-a".to_string(),
        takes: vec![],
        active_take_id: None,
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
        source_sample_rate: Some(44_100),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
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

#[test]
fn child_formant_offset_accumulates_along_child_track() {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let child = timeline.add_track(Some("child".to_string()), Some(root.clone()), None);

    let mut entry = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    entry.extra_curves = HashMap::from([
        (
            child_formant_offset_curve_key(&child),
            vec![100.0, 250.0, -50.0],
        ),
        ("formant_shift_cents".to_string(), vec![50.0, 0.0, 0.0]),
    ]);
    timeline.params_by_root_track.insert(root, entry);

    let mut clip = make_clip();
    clip.track_id = child;

    let cfg = active_child_formant_offset_config(&timeline, &clip.track_id)
        .expect("child formant offset must be active");
    assert_eq!(cfg.layers.len(), 1);

    let effective = build_clip_effective_formant_shift_curve(
        &timeline,
        &clip,
        timeline
            .params_by_root_track
            .get(&clip_track_root(&timeline, &clip).unwrap())
            .unwrap(),
        3,
    )
    .expect("effective formant curve");
    assert_eq!(effective, vec![150.0, 250.0, -50.0]);
}

fn clip_track_root(timeline: &TimelineState, clip: &Clip) -> Option<String> {
    timeline.resolve_root_track_id(&clip.track_id)
}

/// Requirement: **Compose off means the unmodified original audio is heard.** So even with the
/// breath switch on and playback_rate != 1 the processor must not claim time stretching: the
/// caller would skip external stretching and the processor would re-synthesize (the user would
/// still hear breath/tension changes). Stretching is left to the **external** algorithm.
#[test]
fn compose_off_effects_do_not_claim_time_stretch() {
    crate::time_stretch::update_runtime_stretch_settings(
        crate::time_stretch::UserStretchAlgorithm::Signalsmith,
        true,
        None,
        None,
    );
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    timeline.set_track_state(
        &root,
        None,
        None,
        None,
        Some(false),
        Some(crate::state::PitchAnalysisAlgo::NsfHifiganOnnx),
        None,
        None,
    );
    timeline.params_by_root_track.insert(
        root.clone(),
        TrackParamsState {
            frame_period_ms: 5.0,
            ..Default::default()
        },
    );

    let mut clip = make_clip();
    clip.track_id = root;
    clip.playback_rate = 0.5;
    clip.extra_params = Some(HashMap::from([("breath_enabled".to_string(), 1.0)]));

    assert!(
        !processor_should_handle_stretch(&timeline, &clip),
        "Compose 关闭时处理器不得声明处理时间拉伸（否则会重新合成，效果被听到）"
    );
}

fn breath_only_timeline() -> (TimelineState, Clip) {
    // Scenario: Compose off + breath on + Mel Stretch + rate=0.5. Under the new semantics this
    // must not trigger any processor rendering or internal stretch: breath is a "synthesis"
    // parameter and must be fully silent with Compose off.
    crate::time_stretch::update_runtime_stretch_settings(
        crate::time_stretch::UserStretchAlgorithm::Signalsmith,
        true,
        None,
        None,
    );
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    timeline.set_track_state(
        &root,
        None,
        None,
        None,
        Some(false), // compose_enabled = false
        Some(crate::state::PitchAnalysisAlgo::NsfHifiganOnnx),
        None,
        None,
    );
    timeline.params_by_root_track.insert(
        root.clone(),
        TrackParamsState {
            frame_period_ms: 5.0,
            ..Default::default()
        },
    );

    let mut clip = make_clip();
    clip.track_id = root;
    clip.playback_rate = 0.5;
    clip.extra_params = Some(HashMap::from([("breath_enabled".to_string(), 1.0)]));
    (timeline, clip)
}

/// With Compose off, track-level effects must **not** trigger pre-render. The two decisions
/// (external stretch / whole-clip pre-render) share one source and both must be false: if
/// pre-render passes but the stretch decision does not, the realtime engine would get PCM
/// re-synthesized by the processor, i.e. effects heard with Compose off.
#[test]
fn compose_off_effects_require_no_processor_render() {
    let (timeline, clip) = breath_only_timeline();
    assert!(
        !processor_should_handle_stretch(&timeline, &clip),
        "Compose 关闭 ⇒ 不得由效果声明内部拉伸"
    );
    assert!(
        !does_clip_need_processor_render(&timeline, &clip, 0.0),
        "Compose 关闭 ⇒ 不得由效果触发预渲染"
    );
}

/// With Compose off the processor must **not rewrite** the PCM. Stretching is the caller's job
/// (external pre-stretch, decided by `processor_should_handle_stretch == false`), so the PCM
/// must be sample-for-sample unchanged; a processor that still rewrites it would play
/// re-synthesized audio.
#[test]
fn compose_off_leaves_pcm_untouched() {
    let (timeline, clip) = breath_only_timeline();

    // 0.1 s @ 44.1k stereo (short input keeps any ONNX inference fast).
    let frames_in = 4_410usize;
    let original = vec![0.25f32; frames_in * 2];
    let mut pcm = original.clone();
    let applied =
        maybe_apply_pitch_edit_to_clip_segment(&timeline, &clip, 0.0, 0.0, 44_100, &mut pcm)
            .expect("maybe_apply must not error");

    assert!(
        !applied.is_applied(),
        "Compose 关闭 ⇒ 处理器不得被应用（applied 应为 false）"
    );
    assert_eq!(
        pcm.len(),
        original.len(),
        "Compose 关闭 ⇒ PCM 长度不得被改写（拉伸由调用方负责）"
    );
    assert_eq!(
        pcm, original,
        "Compose 关闭 ⇒ PCM 必须逐样本保持原样，用户听到的是原音频"
    );
}

#[test]
fn mel_stretch_with_pending_analysis_keeps_timeline_length() {
    // Regression: Compose on + Mel Stretch + rate != 1 while pitch analysis is not ready (pitch
    // curve cache empty). External stretching was skipped and maybe_apply used to give up when
    // build_clip_input_pitch_curve returned None, leaving audio truncated/zero-padded at source
    // rate. Now a pure-stretch scenario passes an empty curve so the processor falls back to an
    // external stretch algorithm (maybe_apply backs it up when the backend is unavailable); the
    // length must be right.
    crate::time_stretch::update_runtime_stretch_settings(
        crate::time_stretch::UserStretchAlgorithm::Signalsmith,
        true,
        None,
        None,
    );
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    timeline.set_track_state(
        &root,
        None,
        None,
        None,
        Some(true), // compose_enabled = true
        Some(crate::state::PitchAnalysisAlgo::NsfHifiganOnnx),
        None,
        None,
    );
    timeline.params_by_root_track.insert(
        root.clone(),
        TrackParamsState {
            frame_period_ms: 5.0,
            ..Default::default()
        },
    );

    let mut clip = make_clip();
    clip.track_id = root;
    clip.playback_rate = 0.5;
    // No breath, no pitch edit: a pure Mel Stretch scenario.

    let frames_in = 4_410usize;
    let mut pcm = vec![0.25f32; frames_in * 2];
    let applied =
        maybe_apply_pitch_edit_to_clip_segment(&timeline, &clip, 0.0, 0.0, 44_100, &mut pcm)
            .expect("maybe_apply must not error");

    let expected_frames = frames_in * 2;
    assert_eq!(
        pcm.len(),
        expected_frames * 2,
        "mel-stretch clip with pending analysis must keep timeline length (applied={applied:?})"
    );
    assert!(pcm.iter().any(|&v| v.abs() > 1e-4));
}

#[test]
fn hifigan_formant_shift_ignores_near_zero_residual_values() {
    let mut entry = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    entry.extra_curves = HashMap::from([("formant_shift_cents".to_string(), vec![0.1; 500])]);

    assert!(!hifigan_formant_shift_active_for_clip(
        &entry,
        &make_clip(),
        0.0
    ));
}

#[test]
fn hifigan_formant_shift_detects_meaningful_offsets() {
    let mut entry = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    entry.extra_curves = HashMap::from([("formant_shift_cents".to_string(), vec![1.0; 500])]);

    assert!(hifigan_formant_shift_active_for_clip(
        &entry,
        &make_clip(),
        0.0
    ));
}

#[test]
fn common_volume_curve_reads_legacy_hifigan_volume_key() {
    let mut entry = TrackParamsState::default();
    entry.extra_curves = HashMap::from([("hifigan_volume".to_string(), vec![0.5, 0.75, 1.0])]);
    let clip = make_clip();
    assert_eq!(
        common_volume_curve_for_clip(&entry, &clip).map(|v| v.to_vec()),
        Some(vec![0.5, 0.75, 1.0])
    );
    assert_eq!(common_pan_curve_for_clip(&entry, &clip), None);
}

#[test]
fn clip_level_common_curves_take_precedence_over_track_curves() {
    let mut entry = TrackParamsState::default();
    entry.extra_curves = HashMap::from([
        ("volume".to_string(), vec![1.0, 1.0]),
        ("pan".to_string(), vec![0.0, 0.0]),
    ]);
    let mut clip = make_clip();
    clip.extra_curves = Some(HashMap::from([("pan".to_string(), vec![0.5, -0.5])]));

    // The clip overrides pan; it does not override volume, which falls back to the track curve.
    assert_eq!(
        extra_curve_for_clip(&entry, &clip, "pan").map(|v| v.to_vec()),
        Some(vec![0.5, -0.5])
    );
    assert_eq!(
        common_volume_curve_for_clip(&entry, &clip).map(|v| v.to_vec()),
        Some(vec![1.0, 1.0])
    );
    assert_eq!(
        common_pan_curve_for_clip(&entry, &clip).map(|v| v.to_vec()),
        Some(vec![0.5, -0.5])
    );
}

#[test]
fn no_algorithm_bakes_common_mix_curves_into_processor_output() {
    // Volume/pan/dynamics are applied by the mix layer only; no algorithm may apply them again
    // inside the processor (double gain/pan; vslib once did, now removed).
    assert!(!processor_bakes_common_mix_curves(
        SynthPipelineKind::NsfHifiganOnnx
    ));
    assert!(!processor_bakes_common_mix_curves(
        SynthPipelineKind::WorldVocoder
    ));
    #[cfg(feature = "vslib")]
    assert!(!processor_bakes_common_mix_curves(
        SynthPipelineKind::VocalShifterVslib
    ));
}

#[test]
fn vslib_exposes_no_common_mix_curves_as_processor_params() {
    // Regression guard: common parameters may only come from `renderer::all_param_descriptors`.
    // A processor descriptor list containing volume/pan/dyn again means mix-level parameters were
    // pushed back into the algorithm (the coupling this refactor removed).
    for kind in [
        SynthPipelineKind::WorldVocoder,
        SynthPipelineKind::NsfHifiganOnnx,
    ] {
        let own = crate::renderer::get_processor(kind).param_descriptors();
        for d in own {
            assert!(
                !crate::renderer::common_params::is_common_mix_param(d.id),
                "{:?} 不应再声明共通参数 {}",
                kind,
                d.id
            );
        }
    }
}

// -- Curve gate of the breath separation switch --

fn params_with_separation(on: bool) -> HashMap<String, f64> {
    let mut m = HashMap::new();
    m.insert("breath_enabled".to_string(), if on { 1.0 } else { 0.0 });
    m
}

/// **Compose off strips all track-level HiFiGAN effect curves.** The original audio must be
/// heard, so formant, breath and tension curves must not arrive: the synthesis-side assertion
/// for the defect "the user still hears tension changes".
#[test]
fn compose_off_strips_all_hifigan_effect_curves() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32, 0.8]);
    curves.insert("hifigan_tension".to_string(), vec![80.0f32, -40.0]);
    curves.insert("hifigan_growl".to_string(), vec![70.0f32]);
    curves.insert("formant_shift_cents".to_string(), vec![120.0f32]);

    // Even with the separation switch **on**, Compose off must strip them all.
    let gated = gate_hifigan_effect_curves(&curves, &params_with_separation(true), false);

    for key in [
        "breath_gain",
        "hifigan_tension",
        "hifigan_growl",
        "formant_shift_cents",
    ] {
        assert!(
            !gated.contains_key(key),
            "Compose 关闭必须剥离 {key}，否则用户仍能听到该改动"
        );
    }
}

/// **Compose off must not strip mix-level parameters such as volume / pan.** Compose only
/// affects the four "synthesis" parameters (pitch, formant, breath, tension); volume and pan are
/// mix-level and plain audio tracks without Compose support them too (as DYN deliberately does
/// not check compose_enabled). Stripping them would disable volume/pan with Compose.
#[test]
fn compose_off_keeps_mix_level_curves() {
    let mut curves = HashMap::new();
    curves.insert("hifigan_tension".to_string(), vec![80.0f32]);
    curves.insert("volume".to_string(), vec![0.5f32, 1.5]);
    curves.insert("pan".to_string(), vec![-1.0f32, 0.25]);
    curves.insert("dyn".to_string(), vec![0.3f32]);

    let gated = gate_hifigan_effect_curves(&curves, &HashMap::new(), false);

    assert!(!gated.contains_key("hifigan_tension"), "合成参数应被剥离");
    for key in ["volume", "pan", "dyn"] {
        assert!(
            gated.contains_key(key),
            "混音级参数 {key} 不受 Compose 门禁，必须保留"
        );
    }
}

/// Switching off must strip `breath_gain`, `hifigan_tension` and `hifigan_growl`: the core
/// synthesis-side assertion of "takes no part in synthesis" (the processor never receives the
/// curves, so they cannot take effect and the separation path is not triggered).
#[test]
fn separation_off_strips_all_gated_curves() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32, 0.8]);
    curves.insert("hifigan_tension".to_string(), vec![80.0f32, -40.0]);
    curves.insert("hifigan_growl".to_string(), vec![70.0f32]);
    // Control: formant does not depend on separation and must be kept.
    curves.insert("formant_shift_cents".to_string(), vec![120.0f32]);

    let gated = gate_hifigan_effect_curves(&curves, &params_with_separation(false), true);

    assert!(
        !gated.contains_key("breath_gain"),
        "switch off must strip breath_gain so the noise gain cannot apply"
    );
    assert!(
        !gated.contains_key("hifigan_tension"),
        "switch off must strip hifigan_tension so Rd tension cannot apply"
    );
    assert!(
        !gated.contains_key("hifigan_growl"),
        "switch off must strip hifigan_growl so GRWC growl cannot apply"
    );
    assert_eq!(
        gated.get("formant_shift_cents").map(|v| v.as_slice()),
        Some([120.0f32].as_slice()),
        "formant shift goes through the mel stage and must NOT be gated"
    );
}

/// Switching on must keep both curves as they are (no wrong stripping).
#[test]
fn separation_on_keeps_all_gated_curves() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32]);
    curves.insert("hifigan_tension".to_string(), vec![80.0f32]);
    curves.insert("hifigan_growl".to_string(), vec![70.0f32]);

    let gated = gate_hifigan_effect_curves(&curves, &params_with_separation(true), true);

    assert_eq!(
        gated.get("breath_gain").map(|v| v.as_slice()),
        Some([0.5f32].as_slice())
    );
    assert_eq!(
        gated.get("hifigan_tension").map(|v| v.as_slice()),
        Some([80.0f32].as_slice())
    );
    assert_eq!(
        gated.get("hifigan_growl").map(|v| v.as_slice()),
        Some([70.0f32].as_slice())
    );
}

/// Stripping must mean "key missing", never "pass a zero value": `breath_gain = 0` means "mute
/// the whole noise branch", while missing means "unedited, default gain 1.0 (mixed back as is)".
/// They sound different, and confusing them makes sibilants/breath vanish when switching off.
#[test]
fn stripping_removes_the_key_rather_than_zeroing_it() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32]);

    let gated = gate_hifigan_effect_curves(&curves, &params_with_separation(false), true);

    assert!(
        gated.get("breath_gain").is_none(),
        "must remove the key, not replace the curve with zeros"
    );
}

/// The common path (switch on, or no relevant curve) must **borrow** with zero clones; cloning
/// the whole curve table per render for the rare switch-off case would sacrifice the main path.
#[test]
fn common_path_borrows_without_cloning() {
    use std::borrow::Cow;

    // Switch on.
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32]);
    assert!(matches!(
        gate_hifigan_effect_curves(&curves, &params_with_separation(true), true),
        Cow::Borrowed(_)
    ));

    // Switch off but no gated key (no clone needed).
    let empty: HashMap<String, Vec<f32>> = HashMap::new();
    assert!(matches!(
        gate_hifigan_effect_curves(&empty, &params_with_separation(false), true),
        Cow::Borrowed(_)
    ));

    // Switch off with a gated key present: only then clone.
    assert!(matches!(
        gate_hifigan_effect_curves(&curves, &params_with_separation(false), true),
        Cow::Owned(_)
    ));
}

/// **Export window = assembly window**: when the clip start falls between two frames, export
/// must read the frames assembly wrote. Regression: export used `floor(start*1000/fp)` while
/// assembly used `round`; with a fraction >= 0.5 they differ by a frame, delaying the exported
/// PIT envelope by 5 ms while the parameter editor's reference line is right.
#[test]
fn the_export_reads_the_frames_the_assembly_wrote() {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let mut clip = make_clip();
    clip.track_id = root.clone();
    // 1.0026 s x 200 = 200.52: assembly writes at project frame 201 (`floor` would give 200).
    clip.start_sec = 1.0026;
    clip.length_sec = 1.0;
    timeline.clips.push(clip.clone());

    // offset = edit - orig = k x 0.01, so `offsets[0]` directly exposes which frame was read.
    let frames = 600usize;
    timeline.params_by_root_track.insert(
        root,
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; frames],
            pitch_edit: (0..frames).map(|k| 60.0 + k as f32 * 0.01).collect(),
            ..Default::default()
        },
    );

    let offsets = super::compute_clip_export_pitch_offsets(&timeline, &clip)
        .expect("export offsets")
        .offsets;
    assert!(
        (offsets[0] - 2.01).abs() < 1e-4,
        "必须从第 201 帧读（offsets[0] = 2.01），实际 {} ≈ 第 {} 帧",
        offsets[0],
        (offsets[0] / 0.01).round()
    );
    // Length = `round(1.0 s x 200)` = 200 (not `ceil`'s 201): the extra frame belongs to the next
    // clip and would add a content-unrelated point at the envelope end.
    assert_eq!(offsets.len(), 200);
}

// --- Definition of the exported `voiced` ---
//
// These cases pin the one step that is easy to get wrong: `voiced` answers "does this frame
// have a pitch", not "is the offset 0". Judging by `orig > 0 && edit > 0` would classify
// "voiced frames the user never edited" (`edit == 0`, offset already 0) as unvoiced and fill
// them with a neighbor's value, adding a pitch shift out of thin air.

/// Export fixture: a root track + a clip + a given original/edit line. `length_sec` is derived
/// from the original line length so the export window is exactly `orig.len()` frames.
fn export_fixture(orig: Vec<f32>, edit: Vec<f32>) -> (TimelineState, Clip) {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let mut clip = make_clip();
    clip.track_id = root.clone();
    clip.start_sec = 0.0;
    clip.length_sec = orig.len() as f64 * 0.005;
    timeline.clips.push(clip.clone());
    timeline.params_by_root_track.insert(
        root,
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: orig,
            pitch_edit: edit,
            ..Default::default()
        },
    );
    (timeline, clip)
}

/// Voiced but never edited (`edit == 0`): **defined**, offset stays 0.
#[test]
fn voiced_marks_frames_with_an_original_pitch() {
    let (timeline, clip) = export_fixture(vec![60.0, 61.0], vec![0.0, 0.0]);
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.offsets, vec![0.0, 0.0], "没有编辑 ⇒ 偏移 0");
    assert_eq!(
        frames.voiced,
        vec![true, true],
        "有声帧必须算「有定义」，否则填充会把它们移调"
    );
}

/// Original and edit line both 0: no pitch (the kind of frame to fill).
#[test]
fn unvoiced_frames_have_no_original_pitch() {
    let (timeline, clip) = export_fixture(vec![0.0, 60.0], vec![0.0, 62.0]);
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.offsets, vec![0.0, 2.0]);
    assert_eq!(frames.voiced, vec![false, true]);
}

/// No original line but the user hand-drew a target: same as `is_voiced_at_time`, "defined".
/// It must not count as unvoiced: the user explicitly drew that frame, and filling it with a
/// neighbor's value would override intent; staying 0 matches today's behavior.
#[test]
fn a_painted_frame_without_an_original_pitch_counts_as_defined() {
    let (timeline, clip) = export_fixture(vec![0.0, 60.0], vec![62.0, 62.0]);
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.voiced, vec![true, true]);
    // The offset is still 0: without an original line there is no difference to compute and the
    // renderer applies no transform.
    assert_eq!(frames.offsets, vec![0.0, 2.0]);
}

/// Unanalyzed (`pitch_orig` empty) takes the pending fallback: all frames are marked "defined".
/// With no F0 information no frame is "unrecognized", so filling is an identity transform
/// (all `false` would invent an envelope on not-yet-analyzed clips).
#[test]
fn the_pending_offset_fallback_marks_every_frame_as_defined() {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let mut clip = make_clip();
    clip.track_id = root.clone();
    clip.start_sec = 0.0;
    clip.length_sec = 0.02; // 4 frames
    timeline.clips.push(clip.clone());
    timeline.params_by_root_track.insert(
        root,
        TrackParamsState {
            frame_period_ms: 5.0,
            pending_pitch_offset: Some(vec![0.0, 1.0, 0.0, 2.0]),
            ..Default::default()
        },
    );
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.offsets, vec![0.0, 1.0, 0.0, 2.0]);
    assert_eq!(frames.voiced, vec![true; 4]);
}

/// A per-frame level **shorter** than the export window means "unknown" (hold), not silence
/// (interpolate). Easy to get wrong: "no level data" looks like "level is 0", which is below the
/// silence gate and would interpolate, turning "unknown" into "certainly silent". Padding 0 is
/// the one forbidden "fault tolerance" here.
#[test]
fn a_short_level_curve_is_unknown_not_silent() {
    // 10 frames: 0 and 9 voiced (+2 / +3), 1..9 an 8-frame gap without F0 (40 ms > 30 ms).
    let mut orig = vec![0.0f32; 10];
    orig[0] = 60.0;
    orig[9] = 60.0;
    let mut edit = vec![0.0f32; 10];
    edit[0] = 62.0;
    edit[9] = 63.0;
    let (mut timeline, clip) = export_fixture(orig, edit);
    let policy = crate::pitch_bridge::UnvoicedFillPolicy::for_frame_period(
        crate::pitch_bridge::UnvoicedFill::Bridge,
        5.0,
    );
    let root = clip.track_id.clone();

    // Complete level table, all below the silence gate: interpolate.
    timeline
        .params_by_root_track
        .get_mut(&root)
        .expect("entry")
        .dyn_orig = vec![0.0; 10];
    let filled = super::compute_clip_take_pitch_offsets(&timeline, &clip, &policy).expect("filled");
    assert!((filled[1] - 2.0 - 1.0 / 9.0).abs() < 1e-5, "{filled:?}");
    assert!((filled[8] - 2.0 - 8.0 / 9.0).abs() < 1e-5, "{filled:?}");

    // Level covers only the first 5 frames: the tail is "unknown", hold the earlier value.
    timeline
        .params_by_root_track
        .get_mut(&root)
        .expect("entry")
        .dyn_orig = vec![0.0; 5];
    let filled = super::compute_clip_take_pitch_offsets(&timeline, &clip, &policy).expect("filled");
    assert!(
        filled[1..9].iter().all(|value| (value - 2.0).abs() < 1e-6),
        "未知必须 hold 而不是插值：{filled:?}"
    );
}

/// All voiced: filling is an identity transform (the export-side layer must change no value).
#[test]
fn the_fill_is_identity_when_every_frame_is_voiced() {
    let (timeline, clip) = export_fixture(vec![60.0; 8], vec![62.0; 8]);
    let raw = super::compute_clip_export_pitch_offsets(&timeline, &clip)
        .expect("frames")
        .offsets;
    let filled = super::compute_clip_take_pitch_offsets(
        &timeline,
        &clip,
        &crate::pitch_bridge::UnvoicedFillPolicy::default(),
    )
    .expect("filled");
    assert_eq!(filled, raw);
}

/// A **missing** switch equals off (existing semantics of `extra_param_enabled`).
#[test]
fn missing_switch_behaves_as_off() {
    let mut curves = HashMap::new();
    curves.insert("hifigan_tension".to_string(), vec![80.0f32]);
    let gated = gate_hifigan_effect_curves(&curves, &HashMap::new(), true);
    assert!(
        !gated.contains_key("hifigan_tension"),
        "a missing switch key means off, so curves must be stripped"
    );
}
