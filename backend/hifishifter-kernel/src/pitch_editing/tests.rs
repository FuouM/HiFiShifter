#[test]
fn sparse_pitch_edit_only_claims_its_own_range() {
    let mut pitch = vec![0.0f32; 400];
    pitch[100..120].fill(64.0);
    // 5ms 帧：100..120 = 0.5s..0.6s
    assert!(any_user_edit_in_range(5.0, &pitch, 0.49, 0.61));
    assert!(!any_user_edit_in_range(5.0, &pitch, 0.0, 0.49));
    assert!(!any_user_edit_in_range(5.0, &pitch, 0.61, 1.0));
}

// 这两项本身与 `vslib` feature 无关：`processor_bakes_common_mix_curves`
// 是无条件定义的，`SynthPipelineKind` 也只是**变体**受 feature 门控。
// 此前它们被错误地门控在 `feature = "vslib"` 下，于是关闭 vslib 的构建
// 整个测试模块编译不过（`cargo test --no-default-features` 报
// "cannot find function / type"）—— 而那正是没有 vslib DLL 时的构建方式。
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

/// 未知算法在 pitch edit 链路里同样按工程默认算法处理。
///
/// 回归对象：`Unknown` 曾与 `WorldDll` 并在一起走 WORLD，于是工程里存着
/// 本构建不认识的算法名时，引擎静默换成 WORLD 声码器 —— 而界面显示的是
/// nsf-hifigan。两处（渲染链路与 pitch edit 链路）必须给出同一个答案。
/// **轨道设置必须活着穿过显示合成，一直走到合成侧的门禁**（第五轮 P1）。
///
/// 【为什么这条测试必须走完整链路】用户看到的症状是"气声 / 张力 / 怒音一个都
/// 不起作用"，它由两个环节共同造成：显示合成把 `extra_params` 抹成空表
/// （`RootBaseline::display` 的 `..Default::default()`），随后
/// `gate_hifigan_effect_curves` 读不到 `breath_enabled`，把三条曲线一起剥离，
/// 决策侧 `hifigan_tension_active_for_clip` 也一并返回 false。
/// 只钉住前半段，后半段换一种写法就会静默失效 —— 所以这里从"基线带设置"
/// 一路断言到"合成侧不剥离、决策侧判定为活跃"，再反证"没有开关时三条一起消失"。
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

    // 三条被门禁的曲线各画一段（16 帧 × 5 ms = 80 ms）。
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

    // 渲染器读的是 clip 局部数组：它必须同样带着开关。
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

    // 合成侧：开关打开 ⇒ 三条曲线一条都不剥离。
    let gated =
        gate_hifigan_effect_curves(&clip_params.extra_curves, &clip_params.extra_params, true);
    for param in super::HIFIGAN_SEPARATION_GATED_CURVES {
        assert!(gated.contains_key(param), "开关打开时 {param} 不得被剥离");
    }
    // 决策侧：张力在该 clip 区间内必须被判为活跃。
    assert!(
        super::hifigan_tension_active_for_clip(&clip_params, &clip, 0.0),
        "开关打开时张力必须参与渲染决策"
    );
    assert!(super::hifigan_growl_active_for_clip(
        &clip_params,
        &clip,
        0.0
    ));

    // 反证：开关缺席时三条曲线一起消失 —— 这正是用户报障的形状。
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

/// 一根根轨 + 一个 clip + 可选的手绘音高曲线的测试夹具。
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

/// **渲染门禁与"分析会不会跑"必须一致** —— 不一致就是死锁，而用户看到的是
/// "画完参数线不生效"。
///
/// 【为什么需要一条测试专门钉这个】这两件事此前是**两份独立的条件**，于是真的相反过：
/// 门禁靠兜底判据（`does_clip_need_processor_render`，手绘曲线让它为真）在等，
/// 而调度侧只认 compose/dyn ⇒ 没有任何任务会产出原线 ⇒ 渲染永久 pending，
/// 状态栏挂着一个永不收敛的错误。现在两边共用
/// [`crate::pitch_clip::clip_is_analysis_candidate`]，这条测试把"共用"钉住：
/// **门禁在等的每一个组合，调度侧都必须会跑。**
#[test]
fn the_render_gate_and_the_analysis_scheduler_agree() {
    for compose in [false, true] {
        for drawn in [false, true] {
            let (timeline, root) = timeline_with_curve(compose, drawn);
            let waiting =
                crate::pitch_analysis::analysis::root_pitch_assembly_pending(&timeline, &root);
            let will_run = timeline
                .clips
                .iter()
                .any(|clip| crate::pitch_clip::clip_is_analysis_candidate(&timeline, clip, true));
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

/// **没有 FCPE 又不需要 dyn 时谁都不许等**：一条无法被满足的等待比降级输出更糟
/// （降级至少还能听见未处理的音频）。
#[test]
fn without_fcpe_nothing_waits_for_the_original_pitch_line() {
    let (timeline, _root) = timeline_with_curve(true, true);
    let clip = &timeline.clips[0];
    assert!(
        !crate::pitch_clip::clip_is_analysis_candidate(&timeline, clip, false),
        "没有可产出的数据 ⇒ 这个 clip 不该入选分析"
    );
    // 门禁那一侧用同一个函数判断"能不能产出"（`pitch_analysis_can_run`），
    // 所以它同样不会再等 —— 两边是同一个判据，不是两份。
}

/// 导入的目标线即使逐帧等于原线，也必须触发处理器渲染。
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

/// 需求：**Compose 关闭 ⇒ 听到未经任何改动的原音频**。
///
/// 因此即使气声开关为开、playback_rate ≠ 1，处理器也**不得**声明自己处理
/// 时间拉伸 —— 一旦声明，调用方就会跳过外部拉伸，转而由处理器重新合成
/// （用户于是仍能听到气声/张力等改动）。拉伸交由**外部**算法完成。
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
    // 构造"Compose 关闭 + 气声开启 + Mel Stretch + rate=0.5"的场景。
    // 注意：新语义下这组设置**不应**触发任何处理器渲染或内部拉伸 ——
    // 气声属于"合成"参数，Compose 关闭时必须完全静默。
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

/// Compose 关闭时，轨道级效果**不得**触发预渲染。
///
/// 两个判定（外部拉伸决策 / 整 clip 预渲染决策）必须同源：这里断言二者
/// 一致为 false。若预渲染放行而拉伸判定不放行，实时引擎会拿到一份
/// 处理器重新合成过的 PCM —— 等于 Compose 关了却仍听得到效果。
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

/// Compose 关闭时，处理器**不得改写** PCM。
///
/// 【契约变更说明】本测试此前断言"输出长度必须等于时间轴帧数"，因为当时
/// 效果会在 Compose 关闭时照样进入处理器并接管内部拉伸。新需求是
/// "Compose 关闭 ⇒ 未经任何改动的原音频"，于是拉伸责任回到**调用方**
/// （外部预拉伸，由 `processor_should_handle_stretch == false` 决定）。
/// 因此这里断言 PCM 逐样本不变 —— 调用方拿到的必须是原样数据。
/// 若处理器仍改写 PCM，用户就会听到被重新合成过的音频。
#[test]
fn compose_off_leaves_pcm_untouched() {
    let (timeline, clip) = breath_only_timeline();

    // 0.1s @ 44.1k 立体声（短输入让可能的 ONNX 推理保持快速）。
    let frames_in = 4_410usize;
    let original = vec![0.25f32; frames_in * 2];
    let mut pcm = original.clone();
    let applied =
        maybe_apply_pitch_edit_to_clip_segment(&timeline, &clip, 0.0, 0.0, 44_100, &mut pcm)
            .expect("maybe_apply must not error");

    assert!(
        !applied,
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
    // 回归：Compose 开启 + Mel Stretch + rate≠1，但音高分析尚未就绪
    //（pitch 曲线缓存为空）。外部拉伸已被跳过，此前 maybe_apply 在
    // build_clip_input_pitch_curve 返回 None 时直接放弃 → 音频保持源
    // 速率被截断/补零。修复后纯拉伸场景传空曲线让处理器内部回退外部
    // 算法拉伸（后端不可用时在 maybe_apply 兜底），长度必须正确。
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
    // 无气声、无音高编辑 —— 纯 Mel Stretch 场景。

    let frames_in = 4_410usize;
    let mut pcm = vec![0.25f32; frames_in * 2];
    let applied =
        maybe_apply_pitch_edit_to_clip_segment(&timeline, &clip, 0.0, 0.0, 44_100, &mut pcm)
            .expect("maybe_apply must not error");

    let expected_frames = frames_in * 2;
    assert_eq!(
        pcm.len(),
        expected_frames * 2,
        "mel-stretch clip with pending analysis must keep timeline length (applied={applied})"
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

    // clip 覆盖 pan；clip 没有覆盖 volume，回退到 track 级曲线。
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
    // 音量/声像/动态一律由混音层应用；任何算法都不得在处理器内部再应用一次，
    // 否则会出现二次增益/声像（vslib 曾如此，已移除）。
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
    // 回归护栏：共通参数只能由 `renderer::all_param_descriptors` 提供。
    // 若某个处理器的 descriptor 列表里又出现 volume/pan/dyn，
    // 说明有人把"混音级参数"重新塞回了算法内部（正是本次改造要消除的耦合）。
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

// ── 气声分离开关的曲线门禁（需求：关闭时气声与张力不参与合成）──────────

fn params_with_separation(on: bool) -> HashMap<String, f64> {
    let mut m = HashMap::new();
    m.insert("breath_enabled".to_string(), if on { 1.0 } else { 0.0 });
    m
}

/// **Compose 关闭 ⇒ 剥离全部轨道级 HiFiGAN 效果曲线。**
///
/// 需求：Compose 关闭时听到的是**未经任何改动的原音频**，因此共振峰、
/// 气声、张力三条曲线都必须收不到 —— 这是"用户仍能听到张力改动"
/// 这一缺陷的合成侧断言。
#[test]
fn compose_off_strips_all_hifigan_effect_curves() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32, 0.8]);
    curves.insert("hifigan_tension".to_string(), vec![80.0f32, -40.0]);
    curves.insert("hifigan_growl".to_string(), vec![70.0f32]);
    curves.insert("formant_shift_cents".to_string(), vec![120.0f32]);

    // 即使分离开关是**开**的，Compose 关闭也必须全部剥离。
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

/// **Compose 关闭不得剥离音量 / 声相这类混音级参数。**
///
/// 需求口径：Compose 只影响**音高、共振峰、气声、张力**这四类"合成"参数；
/// 音量与声相是**混音级**参数，未开 Compose 的原始音频轨道同样要支持
/// （项目里对动态(DYN)已有同样说明："刻意不检查 compose_enabled"）。
/// 若把它们一并剥离，关掉 Compose 就会连音量/声相一起失效。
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

/// 关闭开关必须剥掉 `breath_gain`、`hifigan_tension` 与 `hifigan_growl`。
///
/// 这是需求「不参与合成」的**合成侧**核心断言：处理器收不到这两条曲线，
/// 无论其内部逻辑如何都不会生效，分离路径也不会被触发。
#[test]
fn separation_off_strips_all_gated_curves() {
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32, 0.8]);
    curves.insert("hifigan_tension".to_string(), vec![80.0f32, -40.0]);
    curves.insert("hifigan_growl".to_string(), vec![70.0f32]);
    // 对照项：共振峰与分离无关，必须保留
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

/// 开启开关必须**原样保留**两条曲线（不得误剥）。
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

/// 剥离必须是"键缺失"，**不能**退化成"传零值"。
///
/// `breath_gain = 0` 表示"噪声整条静音"，而缺失表示"未编辑 ⇒ 默认增益 1.0
/// （原样混回）"。两者听感不同，混淆会让关闭开关时齿音/气声消失。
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

/// 常态路径（开关开启、或没有相关曲线）必须**借用**、零克隆。
///
/// 关闭开关是少数情况；若为了它让每次渲染都克隆整张曲线表，
/// 就为了一个边界情况牺牲了主路径。
#[test]
fn common_path_borrows_without_cloning() {
    use std::borrow::Cow;

    // 开关开启
    let mut curves = HashMap::new();
    curves.insert("breath_gain".to_string(), vec![0.5f32]);
    assert!(matches!(
        gate_hifigan_effect_curves(&curves, &params_with_separation(true), true),
        Cow::Borrowed(_)
    ));

    // 开关关闭但没有被门禁的键（无需克隆）
    let empty: HashMap<String, Vec<f32>> = HashMap::new();
    assert!(matches!(
        gate_hifigan_effect_curves(&empty, &params_with_separation(false), true),
        Cow::Borrowed(_)
    ));

    // 开关关闭且确有被门禁的键 ⇒ 此时才克隆
    assert!(matches!(
        gate_hifigan_effect_curves(&curves, &params_with_separation(false), true),
        Cow::Owned(_)
    ));
}

/// **导出窗口 = 组装窗口**：片段起点落在两帧之间时，导出必须读组装写进去的那几帧。
///
/// 【回归对象】导出侧曾用 `floor(start·1000/fp)` 而组装侧用 `round`。小数部分 ≥ 0.5
/// 时两者差一帧 ⇒ 导出的 PIT 包络整体晚 5 ms，而参数编辑器的参考线是准的 ——
/// 用户看到的是"导出的和界面上不一样"，却查不出差在哪一帧上。
#[test]
fn the_export_reads_the_frames_the_assembly_wrote() {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let mut clip = make_clip();
    clip.track_id = root.clone();
    // 1.0026 s × 200 = 200.52 ⇒ 组装写在工程帧 201（`floor` 会给 200）。
    clip.start_sec = 1.0026;
    clip.length_sec = 1.0;
    timeline.clips.push(clip.clone());

    // 偏移 = edit − orig = k × 0.01 ⇒ `offsets[0]` 直接暴露"读的是第几帧"。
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
    // 长度 = `round(1.0 s × 200)` = 200（不是 `ceil` 的 201）：多读的那一帧
    // 属于下一个片段，会在包络末尾造出一个与内容无关的点。
    assert_eq!(offsets.len(), 200);
}

// ─── 导出的 `voiced` 口径 ───────────────────────────────────────────────
//
// 这一组用例钉的是**唯一**容易做错的那一步：`voiced` 回答"这一帧有没有音高"，
// 不回答"偏移是不是 0"。用 `orig > 0 && edit > 0` 判会把"用户从未编辑过的
// 有声帧"（`edit == 0`，偏移本来就是 0）全部判成 unvoiced 并填成邻居的值 ——
// 等于凭空给它们加了移调。

/// 一根根轨 + 一个 clip + 指定原线/编辑线的导出夹具。
///
/// `length_sec` 由原线长度反算，保证导出窗口正好是 `orig.len()` 帧。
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

/// 有声但用户没编辑过（`edit == 0`）⇒ **有定义**，偏移保持 0。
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

/// 原线与编辑线都为 0 ⇒ 没有音高（这正是要填的那一类）。
#[test]
fn unvoiced_frames_have_no_original_pitch() {
    let (timeline, clip) = export_fixture(vec![0.0, 60.0], vec![0.0, 62.0]);
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.offsets, vec![0.0, 2.0]);
    assert_eq!(frames.voiced, vec![false, true]);
}

/// 没有原线但用户手绘了目标 ⇒ 与 `is_voiced_at_time` 同义：算"有定义"。
///
/// 【为什么不能算 unvoiced】那一帧是用户**明确点过**的。把它填成邻居的值等于
/// 覆盖用户的意思；保持 0 至少与今天一致。
#[test]
fn a_painted_frame_without_an_original_pitch_counts_as_defined() {
    let (timeline, clip) = export_fixture(vec![0.0, 60.0], vec![62.0, 62.0]);
    let frames = super::compute_clip_export_pitch_offsets(&timeline, &clip).expect("frames");
    assert_eq!(frames.voiced, vec![true, true]);
    // 偏移仍是 0：没有原线就无从算差值，渲染端也不做变换。
    assert_eq!(frames.offsets, vec![0.0, 2.0]);
}

/// 未分析（`pitch_orig` 为空）走 pending 回退 ⇒ 全部标成"有定义"。
///
/// 没有 F0 信息 ⇒ 没有任何一帧可以被称为"未识别"，填充因此是恒等变换。
/// 反过来（全标 `false`）会让填充在"还没分析"的片段上凭空造出一条包络。
#[test]
fn the_pending_offset_fallback_marks_every_frame_as_defined() {
    let mut timeline = TimelineState::default();
    let root = timeline.add_track(Some("root".to_string()), None, None);
    let mut clip = make_clip();
    clip.track_id = root.clone();
    clip.start_sec = 0.0;
    clip.length_sec = 0.02; // 4 帧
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

/// 逐帧电平比导出窗口**短** ⇒ 按"未知"处理（hold），不是按静音处理（插值）。
///
/// 【为什么这条最容易写错】"没有电平数据"看起来像"电平是 0"，而 0 低于静音门 ⇒
/// 判成静音 ⇒ 插值。于是"不知道"被悄悄翻译成"确定的静音"，一条本该 hold 的长间隙
/// 开始凭空造中间调。补 0 是这里唯一**不能**做的"容错"。
#[test]
fn a_short_level_curve_is_unknown_not_silent() {
    // 10 帧：0 与 9 有声（+2 / +3），1..9 是无 F0 的 8 帧间隙（40 ms > 默认 30 ms）。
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

    // 电平齐全且整段低于静音门 ⇒ 插值。
    timeline
        .params_by_root_track
        .get_mut(&root)
        .expect("entry")
        .dyn_orig = vec![0.0; 10];
    let filled = super::compute_clip_take_pitch_offsets(&timeline, &clip, &policy).expect("filled");
    assert!((filled[1] - 2.0 - 1.0 / 9.0).abs() < 1e-5, "{filled:?}");
    assert!((filled[8] - 2.0 - 8.0 / 9.0).abs() < 1e-5, "{filled:?}");

    // 电平只有前 5 帧 ⇒ 尾部"不知道" ⇒ hold 前值。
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

/// 全 voiced ⇒ 填充是恒等变换（导出侧新增的那一层不得改动任何值）。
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

/// 开关**缺失**等同关闭（`extra_param_enabled` 的既有语义）。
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
