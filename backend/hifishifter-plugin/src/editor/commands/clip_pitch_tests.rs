use super::*;
use hifishifter_plugin_core::sync;

/// The reference-curve command slices the clip's **own content cache** (not the root-track
/// composite) and returns no payload until analysis exists; sending an all-zero curve would
/// make the frontend cache "not computed yet" as "none" (see `useClipPitchHydration`).
#[test]
fn the_pitch_reference_curve_comes_from_the_clip_content_cache() {
    use hifishifter_kernel::pitch_analysis::cache::{
        clip_pitch_cache_key, store_clip_pitch_cache, CachedClipPitch,
    };
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    // The idle pump may resync the clip from the host between the edit below and the reads.
    editor.stop_actor_for_test();
    let (clip_id, clip, period) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        // The fixture clip has only 4 samples; give it a distinguishable window (50 ms, 100 ms).
        clip.start_sec = 0.05;
        clip.length_sec = 0.1;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(0.1);
        clip.set_playback_rate(1.0);
        // The pitch cache is process-wide and the fixture source id (`ara://source`) is shared
        // by many tests, so use a content token unique to this test to avoid leaking state.
        clip.set_content_identity(
            hifishifter_kernel::state::ClipContentIdentity::from_published_token(
                "test://clip-pitch-command",
            ),
        );
        let snapshot = clip.clone();
        (clip_id, snapshot, timeline.frame_period_ms().max(0.1))
    };

    // 1. No cache: no payload at all (never an all-zero curve).
    let empty = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    assert_eq!(
        empty["payloads"].as_array().unwrap().len(),
        0,
        "分析未完成时不得回一条全 0 曲线：{empty}"
    );

    // 2. Seed an "analysis done" cache (the single write point); the command must slice it
    // by the clip window.
    let key = clip_pitch_cache_key(&clip, period).expect("clip has a content identity");
    let mut midi = Vec::with_capacity(200);
    for index in 0..200 {
        midi.push(if index % 2 == 0 { 57.0_f32 } else { 59.0_f32 });
    }
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi,
        level: vec![1.0; 200],
    });

    let payload = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let payloads = payload["payloads"].as_array().unwrap();
    assert_eq!(
        payloads.len(),
        1,
        "有内容缓存的 clip 必须回一条 payload：{payload}"
    );
    assert_eq!(payloads[0]["clip_id"], json!(clip_id));
    assert!((payloads[0]["curve_start_sec"].as_f64().unwrap() - 0.05).abs() < 1e-9);
    assert!((payloads[0]["frame_period_ms"].as_f64().unwrap() - period).abs() < 1e-9);
    // The curve describes the source span the clip consumes now; the frontend uses it to
    // decide whether a move invalidates it.
    let window = payloads[0]["source_window_sec"].as_array().unwrap();
    assert!((window[0].as_f64().unwrap() - 0.0).abs() < 1e-9);
    assert!((window[1].as_f64().unwrap() - 0.1).abs() < 1e-9);
    let curve = payloads[0]["midi_curve"].as_array().unwrap();
    let expected = (((0.1_f64 * 1000.0) / period).round()).max(1.0) as usize;
    assert_eq!(curve.len(), expected);
    assert_eq!(curve[0], json!(57.0));
    assert_eq!(curve[1], json!(59.0));
}
/// Seeds a reference-curve clip with finished analysis and distinguishable geometry. The
/// cache is keyed by `(content identity, consumed window)`, so each geometry change needs
/// a fresh seed; otherwise no payload is returned and sequence semantics go untested.
fn seed_pitch_reference_clip(
    editor: &EditorSession,
    token: &str,
    start_sec: f64,
    length_sec: f64,
) -> (String, f64) {
    use hifishifter_kernel::pitch_analysis::cache::{
        clip_pitch_cache_key, store_clip_pitch_cache, CachedClipPitch,
    };
    let (clip_id, clip, period) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.start_sec = start_sec;
        clip.length_sec = length_sec;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(length_sec);
        clip.set_playback_rate(1.0);
        // As above: the cache is process-wide, so the token must be unique per test.
        clip.set_content_identity(
            hifishifter_kernel::state::ClipContentIdentity::from_published_token(token),
        );
        let snapshot = clip.clone();
        (clip_id, snapshot, timeline.frame_period_ms().max(0.1))
    };
    let key = clip_pitch_cache_key(&clip, period).expect("clip has a content identity");
    let frames = (((length_sec * 1000.0) / period).round().max(2.0) as usize) * 4;
    let midi = (0..frames)
        .map(|index| if index % 2 == 0 { 57.0_f32 } else { 59.0_f32 })
        .collect();
    store_clip_pitch_cache(CachedClipPitch {
        key,
        midi,
        level: vec![1.0; frames],
    });
    (clip_id, period)
}

/// Pull and push share one sequence space (I6). Window validation only says whether a
/// description matches the current geometry, not whether it is older than what the client
/// has; the sequence number is the only ordering, so both channels must carry it.
#[test]
fn a_pull_returns_the_same_emit_seq_as_the_last_push() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    editor.stop_actor_for_test();
    let (clip_id, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stable", 0.05, 0.1);

    let first = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let second = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let a = &first["payloads"][0];
    let b = &second["payloads"][0];
    assert_eq!(
        a["emit_seq"], b["emit_seq"],
        "同一份几何连取两次必须是同一代：{first} / {second}"
    );
    assert_eq!(a["geometry_key"], b["geometry_key"]);
    assert!(
        a["emit_seq"].as_u64().unwrap_or(0) >= 1,
        "序号从 1 起（0 保留给「没有身份」）：{first}"
    );
    // The generation a pull claims must equal the push-side identity field by field.
    let clip = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .unwrap()
            .clone()
    };
    let (key, seq) = editor.clip_pitch_emit_identity(&clip);
    assert_eq!(a["geometry_key"].as_u64(), Some(key));
    assert_eq!(a["emit_seq"].as_u64(), Some(seq));
}

/// Geometry change: a pull must allocate a larger sequence and the window follows the new
/// geometry (I7).
#[test]
fn a_pull_for_a_stale_geometry_allocates_a_new_seq() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    editor.stop_actor_for_test();
    let (clip_id, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stale", 0.05, 0.1);
    let before = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let before_seq = before["payloads"][0]["emit_seq"].as_u64().unwrap();

    // Stretch: length 0.1 -> 0.2 (source window becomes [0, 0.2)).
    let (_, _period) =
        seed_pitch_reference_clip(&editor, "test://clip-pitch-emit-stale", 0.05, 0.2);
    let after = clip_pitch_data(&editor, &json!({"clipIds": [clip_id.clone()]})).unwrap();
    let after_seq = after["payloads"][0]["emit_seq"].as_u64().unwrap();
    assert!(
        after_seq > before_seq,
        "几何变了必须领新序号（before={before_seq} after={after_seq}）：{after}"
    );
    let window = after["payloads"][0]["source_window_sec"]
        .as_array()
        .unwrap();
    assert!((window[0].as_f64().unwrap() - 0.0).abs() < 1e-9);
    assert!(
        (window[1].as_f64().unwrap() - 0.2).abs() < 1e-9,
        "窗口必须跟到新几何：{after}"
    );
}
