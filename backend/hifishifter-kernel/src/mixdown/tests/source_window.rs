use super::*;
use crate::state::TimelineState;

const RATE: u32 = 44_100;
const SOURCE_PATH: &str = "ara://window";

/// 一段可分辨的交错立体声（左右反相，便于发现声道串位）。
fn ramp_frames(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let value = (i as f32) / (frames.max(1) as f32);
            [value, -value]
        })
        .collect()
}

/// 单 clip：时间线 `[start, start+len)`，消费源同相位的一段。
fn timeline(source_sec: f64, start_sec: f64, len_sec: f64) -> TimelineState {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("W".into()),
        Some(start_sec),
        Some(len_sec),
        None,
    );
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_path = Some(SOURCE_PATH.into());
        c.source_start_sec = start_sec;
        c.source_end_sec = start_sec + len_sec;
        c.duration_sec = Some(source_sec);
        c.playback_rate = 1.0;
        c.loop_enabled = false;
    }
    tl.project_sec = start_sec + len_sec;
    tl
}

fn options() -> MixdownOptions {
    MixdownOptions {
        sample_rate: RATE,
        start_sec: 0.0,
        end_sec: None,
        stretch: StretchAlgorithm::LinearResample,
        apply_pitch_edit: false,
        output: OutputSpec::wav_32f(),
        quality_preset: QualityPreset::Export,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: GainScope::AppOwned,
    }
}

fn host(
    samples: Vec<f32>,
    total_frames: usize,
    origin_frame: usize,
) -> HashMap<String, MixdownPcm> {
    HashMap::from([(
        SOURCE_PATH.to_string(),
        MixdownPcm {
            sample_rate: RATE,
            channels: 2,
            total_frames,
            origin_frame,
            samples: Arc::new(samples),
            identity: test_identity(),
        },
    )])
}

fn render(tl: &TimelineState, sources: &HashMap<String, MixdownPcm>) -> Vec<f32> {
    render_mixdown_with_pcm(tl, options(), sources)
        .expect("render")
        .3
}

/// **窗口化不得改变任何一个样本。**
#[test]
fn a_windowed_source_renders_exactly_like_the_whole_one() {
    let total = 10 * RATE as usize;
    let tl = timeline(10.0, 5.0, 0.1);
    let whole = ramp_frames(total);
    let full = render(&tl, &host(whole.clone(), total, 0));
    assert!(
        full.iter().any(|value| *value != 0.0),
        "夹具必须产出非零音频，否则这条用例什么也没证明"
    );
    let need = match clip_source_read(&tl.clips[0], RATE, total, (5.0, 5.1)) {
        SourceRead::Frames(range) => range,
        other => panic!("非 Loop clip 必须是单一区间，实际 {other:?}"),
    };
    assert_eq!(need.start, 220_500, "5 s @44.1k");
    let windowed: Vec<f32> = whole[need.start * 2..need.end * 2].to_vec();
    let win = render(&tl, &host(windowed, total, need.start));
    assert_eq!(full.len(), win.len());
    assert!(
        full == win,
        "窗口化渲染必须与整份源逐样本一致（差异即「少读了一段」）"
    );
}

/// **窗口不够必须报错，不能钳位、不能补零。**
#[test]
fn a_window_that_does_not_cover_the_read_range_fails_loudly() {
    let total = 10 * RATE as usize;
    let tl = timeline(10.0, 5.0, 0.1);
    let error =
        render_mixdown_with_pcm(&tl, options(), &host(ramp_frames(1_000), total, 0)).unwrap_err();
    assert!(
        error.contains("does not cover"),
        "错误必须指名「窗口不足」，实际：{error}"
    );
}

/// **窗口越过媒体末端要报错。**
#[test]
fn a_window_past_the_media_end_is_rejected() {
    let total = 10 * RATE as usize;
    let tl = timeline(10.0, 5.0, 0.1);
    let mut sources = host(ramp_frames(1_000), total, total - 500);
    // 人为造一个"窗口超出媒体"的形状：500 帧的缓冲声称从 total−500 开始，
    // 但 total 被写小 ⇒ origin + frames > total。
    sources.get_mut(SOURCE_PATH).unwrap().total_frames = total - 600;
    let error = render_mixdown_with_pcm(&tl, options(), &sources).unwrap_err();
    assert!(
        error.contains("exceeds the media"),
        "错误必须指名窗口越过媒体，实际：{error}"
    );
}

/// **媒体总时长来自 `total_frames`，不是窗口长度。**
///
/// 一条跨过媒体末端的 clip：只有前 0.05 s 有内容，其余是尾部静音。若实现拿窗口
/// 长度当媒体长度，`src_end_limit` 会夹到窗口内 ⇒ 整条 clip 变静音。
#[test]
fn the_media_duration_comes_from_total_frames_not_from_the_window() {
    let total = 10 * RATE as usize;
    let tl = timeline(10.0, 9.95, 0.1);
    let whole = ramp_frames(total);
    let need = match clip_source_read(&tl.clips[0], RATE, total, (9.95, 10.05)) {
        SourceRead::Frames(range) => range,
        other => panic!("非 Loop clip 必须是单一区间，实际 {other:?}"),
    };
    let windowed = whole[need.start * 2..need.end * 2].to_vec();
    let out = render(&tl, &host(windowed, total, need.start));
    let boundary = (10.0 * f64::from(RATE)) as usize * 2;
    let head: f32 = out[..boundary].iter().map(|value| value.abs()).sum();
    assert!(head > 1.0, "媒体末端之前的内容必须还在，实际幅度和 {head}");
    // 重采样后的混音窗口按帧取整，末端允许 1~2 帧的落点余量。
    let tail: f32 = out[boundary + 4..].iter().map(|value| value.abs()).sum();
    assert!(tail < 1e-3, "媒体末端之后必须是静音，实际幅度和 {tail}");
}

/// **循环源：不跨末端可窗口化；跨了就必须整份媒体。**
#[test]
fn a_loop_clip_needs_the_whole_media_only_when_it_wraps() {
    let total = RATE as usize; // 1 s
    let mut tl = timeline(1.0, 0.0, 0.1);
    {
        let c = &mut tl.clips[0];
        c.loop_enabled = true;
        c.source_start_sec = 0.2;
        c.source_end_sec = 0.3;
    }
    assert_eq!(
        clip_source_read(&tl.clips[0], RATE, total, (0.0, 0.1)),
        SourceRead::Frames(8_820..13_230),
        "0.2 s 处的锚点 + 0.1 s 消费量：一个普通区间"
    );
    let whole = ramp_frames(total);
    let windowed = whole[8_820 * 2..13_230 * 2].to_vec();
    let by_window = render(&tl, &host(windowed, total, 8_820));
    let by_whole = render(&tl, &host(whole.clone(), total, 0));
    assert!(by_window == by_whole, "不跨末端的循环段必须逐样本一致");
    assert!(by_whole.iter().any(|value| *value != 0.0));

    // 锚点推到末尾：回绕让所需帧集合变成 [a, D) ∪ [0, b)。
    tl.clips[0].source_start_sec = 0.95;
    tl.clips[0].source_end_sec = 0.95;
    assert_eq!(
        clip_source_read(&tl.clips[0], RATE, total, (0.0, 0.1)),
        SourceRead::WholeMedia
    );
    let error =
        render_mixdown_with_pcm(&tl, options(), &host(ramp_frames(1_000), total, 0)).unwrap_err();
    assert!(
        error.contains("does not cover loop wrap"),
        "回绕窗口不足必须报错，实际：{error}"
    );
}
