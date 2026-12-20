use super::*;
use crate::state::{ClipFormantMorph, TrackParamsState};
use crate::synth_clip_cache::compute_rendered_clip_hash;
use std::collections::HashMap;

const SR: u32 = 44_100;
const RENDERER: &str = "nsf_hifigan_onnx";
const SCALE: &str = "scale-signature";

/// 基准 clip：字段取"常见值"，与 `pitch_editing` 的测试夹具同形。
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

/// 基准参数：带两条非空曲线，避免"空切片"让某些字段变化不可见。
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

/// 键的**敏感性**：任一影响渲染结果的输入变化都必须改变哈希。
///
/// 【为什么逐项钉住】键一旦漏掉某个渲染输入，两种不同参数的渲染就会共用同一个
/// 缓存条目 —— 缓存会把为 A 参数渲染的音频当作 B 参数的结果返回，属于本模块
/// 契约里最严重的"跨参数误命中"。新增渲染输入时，必须同时在这里补一行。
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

    // ── clip 侧 ──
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

    // ── 参数侧 ──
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

    // ── 调用方上下文 ──
    // 注意：`RenderedClipHashInput` 借用 clip / entry，必须先落成局部变量，
    // 否则返回值的生命周期长于临时量。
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

/// 反向契约：**刻意不参与**本键的输入必须留在键外。
///
/// 【为什么也要钉住】`breath_gain` 有独立的缓存键（噪声 stem，见
/// `synth_clip_cache::include_rendered_extra_curve`），把它并进渲染键会让
/// "只调了气声"也触发整段重渲染 —— 那是本缓存设计里被明确避免的开销。
/// 反过来，`volume` / `pan` / `dyn` 在混音阶段实时应用，同样不该进键。
///
/// 【`hifigan_tension` 已**移出**本清单】张力不再是"渲染后处理 + 独立缓存变体"，
/// 而是声码器内部的 mel 域操作（`audio/rd_tension.rs`），随渲染一起产出。
/// 它因此**必须**参与渲染键 —— 见 `tension_participates_in_the_key`。
#[test]
fn deliberately_excluded_inputs_stay_out_of_the_key() {
    let base = hash_of(&base_clip(), &base_entry());

    for excluded in [
        "breath_gain",
        // 共通混音参数：实时应用，不烘焙进渲染。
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

/// 正向契约：`hifigan_tension` **必须**参与渲染键。
///
/// 【为什么必须钉住】张力迁移为声码器内部的 mel 域操作后，它的独立性消失了：
/// 不再有 `TensionRenderedClipCache`，也没有任何后处理步骤会在快照阶段按张力
/// 曲线重新加工 PCM。若它仍被排除在键外，"改张力 → 命中同一 hash → 播旧音频"
/// 就会静默发生，且磁盘缓存会让这种错配跨会话持续。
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

/// 正向契约：`hifigan_growl` 同样必须参与渲染键。
///
/// 怒音在谐波支上改变送入声码器的波形；若不进键，改曲线会命中旧渲染
/// （跨会话的磁盘缓存还会让错配持续）。它和 tension 属于同一类输入。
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
