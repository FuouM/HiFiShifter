use super::*;
use hifishifter_kernel::pitch_clip::ClipPitchCurve;
use hifishifter_kernel::state::{Clip, TimelineState};

fn clip(id: &str, start: f64, length: f64) -> Clip {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "track_id": "root",
        "name": id,
        "start_sec": start,
        "length_sec": length,
    }))
    .expect("clip fixture")
}

fn timeline(clips: Vec<Clip>) -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [],
        "clips": clips,
        "bpm": 120.0,
        "project_sec": 60.0,
    }))
    .expect("timeline fixture")
}

fn curve(clip: &Clip) -> ClipPitchCurve {
    ClipPitchCurve {
        clip_id: clip.id.clone(),
        curve_start_sec: clip.start_sec,
        source_window_sec: [clip.start_sec, clip.start_sec + clip.length_sec],
        midi_curve: vec![60.0, 61.0],
        frame_period_ms: 5.0,
    }
}

/// **cache miss 不算发出**：第一轮构建不出来时，第二轮必须还能再试一次。
///
/// 【为什么这是问题一的根因】旧实现无条件把指纹写进"已发出"表，于是分析
/// 完成、缓存可用之后这一轮被跳过 —— 现场 54 条 clip 全部命中 cache miss，
/// 参考线从此永久空白。
#[test]
fn a_cache_miss_does_not_mark_the_curve_as_sent() {
    let timeline = timeline(vec![clip("a", 0.0, 1.0)]);
    let mut seq = 0u64;
    let (payloads, next, misses) =
        plan_clip_pitch_emit(&timeline, &HashMap::new(), 5.0, &mut seq, |_| None);
    assert!(payloads.is_empty(), "构建不出来就不得发送");
    assert_eq!(misses, 1);
    assert!(
        next.is_empty(),
        "未命中不得留下身份：留下就等于宣布已经发过"
    );

    // 第二轮：缓存可用。因为上一轮没记账，这一次必须真的发出去。
    let (payloads, next, misses) =
        plan_clip_pitch_emit(&timeline, &next, 5.0, &mut seq, |clip| Some(curve(clip)));
    assert_eq!(payloads.len(), 1, "缓存可用之后必须补发");
    assert_eq!(misses, 0);
    assert_eq!(next.get("a").map(|entry| entry.seq), Some(1));
}

/// 几何没变 ⇒ 不重算、不发送，但身份必须原样保留。
#[test]
fn an_unchanged_clip_is_not_rebuilt() {
    let timeline = timeline(vec![clip("a", 0.0, 1.0)]);
    let mut seq = 7u64;
    let (_, first, _) = plan_clip_pitch_emit(&timeline, &HashMap::new(), 5.0, &mut seq, |clip| {
        Some(curve(clip))
    });
    let mut built = 0usize;
    let (payloads, second, _) = plan_clip_pitch_emit(&timeline, &first, 5.0, &mut seq, |clip| {
        built += 1;
        Some(curve(clip))
    });
    assert_eq!(built, 0, "指纹没变就不该再构建一次曲线");
    assert!(payloads.is_empty());
    assert_eq!(second.get("a"), first.get("a"));
    assert_eq!(seq, 8, "没有新载荷就不该消耗序号（首轮已经用掉 7）");
}

/// 52 条里只改 1 条 ⇒ 只发 1 条（不是每次全量重发）。
#[test]
fn only_the_changed_clip_is_pushed() {
    let clips: Vec<Clip> = (0..52)
        .map(|index| clip(&format!("c{index}"), index as f64, 1.0))
        .collect();
    let before = timeline(clips);
    let mut seq = 0u64;
    let (_, emitted, _) = plan_clip_pitch_emit(&before, &HashMap::new(), 5.0, &mut seq, |clip| {
        Some(curve(clip))
    });
    assert_eq!(emitted.len(), 52);

    // 只有第 7 条被拉伸。
    let mut after = before.clone();
    after.clips[7].length_sec = 2.0;
    let (payloads, next, _) =
        plan_clip_pitch_emit(&after, &emitted, 5.0, &mut seq, |clip| Some(curve(clip)));
    assert_eq!(payloads.len(), 1, "只该发变过的那一条");
    assert_eq!(payloads[0].0.clip_id, "c7");
    assert_eq!(next.len(), 52, "未变的 51 条身份必须保留");
    assert_eq!(
        next.get("c7").map(|entry| entry.source_window),
        Some([7.0, 9.0])
    );
}

/// 序号必须单调：同一轮里两条 clip 各拿一个不同的号。
#[test]
fn emit_sequence_is_monotonic_within_a_round() {
    let timeline = timeline(vec![clip("a", 0.0, 1.0), clip("b", 2.0, 1.0)]);
    let mut seq = 0u64;
    let (payloads, _, _) =
        plan_clip_pitch_emit(&timeline, &HashMap::new(), 5.0, &mut seq, |clip| {
            Some(curve(clip))
        });
    assert_eq!(payloads.len(), 2);
    assert!(
        payloads[0].2 < payloads[1].2,
        "同一轮的两条载荷序号必须递增"
    );
    assert_eq!(seq, 2);
}
