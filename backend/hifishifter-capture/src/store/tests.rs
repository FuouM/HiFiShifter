use super::*;

fn store() -> CaptureStore {
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store
}

/// **T19: a block deferred by lock contention is replayed into the take.**
///
/// Why this is the third main regression for symptom 1: while a non-audio thread
/// holds the capture lock (refilling spares, collecting segments, UI reads), the
/// audio thread's try_lock fails. The old code dropped the block outright, so
/// expected_next no longer matched and the projection left a hole in the snapshot -
/// audible as music disappearing and then restarting.
#[test]
fn a_block_deferred_by_lock_contention_is_replayed_into_the_take() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 512].into_boxed_slice());
    // Hold the lock: from here on, on_block's try_lock must fail.
    let guard = store.capture.lock_or_recover();
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert_eq!(store.bypass_pending(), 1, "the block must be deferred");
    drop(guard);
    // Feed the next block: the deferred one must be replayed first, then this.
    store.on_block(InputBlock {
        start: 512,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert_eq!(
        store.bypass_pending(),
        0,
        "the slot must be empty after replay"
    );
    assert_eq!(
        store.bypass_counters(),
        (0, 1),
        "the block must be saved, not lost"
    );
    let _ = store.stop();
    let (timeline, _, _) = store.render_input().expect("has material");
    // Two adjacent blocks make one clip. If the first had been dropped there would
    // be two clips and a hole between them.
    assert_eq!(
        timeline.clips.len(),
        1,
        "a deferred block must be replayed; dropping it leaves a hole in the snapshot"
    );
}

/// **T19: an overflowing bypass counts the drop instead of losing it silently.**
#[test]
fn an_overflowing_bypass_counts_the_drop_instead_of_losing_it_silently() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 512].into_boxed_slice());
    let guard = store.capture.lock_or_recover();
    for index in 0..(BYPASS_SLOTS + 2) as i64 {
        store.on_block(InputBlock {
            start: index * 512,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    assert_eq!(store.bypass_pending(), BYPASS_SLOTS, "slots are full");
    let (dropped, _) = store.bypass_counters();
    assert_eq!(dropped, 2, "the overflow must be counted");
    drop(guard);
}
/// Recording cannot start without a declared project rate (segment capacity is unknown).
#[test]
fn arming_requires_a_declared_project_rate() {
    let store = CaptureStore::default();
    assert!(store.start().is_err());
    store.note_project_rate(48_000.0);
    assert!(store.start().is_ok());
}

/// Record, stop, get a take with clips.
#[test]
fn a_capture_round_trip_produces_a_take_with_clips() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 4096].into_boxed_slice());
    for index in 0..4_i64 {
        store.on_block(InputBlock {
            start: index * 4096,
            frames: 4096,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    let id = store.stop().unwrap();
    let status = store.status();
    assert_eq!(status.state, "ready");
    assert_eq!(status.active_take, Some(id));
    assert_eq!(status.take_count, 1);
    let (timeline, regions, sources) = store.render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "连续块应合成一个片段");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    assert!(store.has_material());
}

/// A fully silent recording is still material. Projection drops all-silent parts, so
/// `summary.clips == 0`; `has_material` must be answered by "is there a take", otherwise
/// output arbitration would fall through to host pass-through and hide "edits not applied".
#[test]
fn an_all_silent_recording_is_still_material() {
    let store = store();
    store.start().unwrap();
    let silence: &'static [f32] = Box::leak(vec![0.0_f32; 4096].into_boxed_slice());
    for index in 0..2_i64 {
        store.on_block(InputBlock {
            start: index * 4096,
            frames: 4096,
            sample_rate: 48_000.0,
            planes: [Some(silence), Some(silence)],
            playing: true,
        });
    }
    store.stop().unwrap();
    assert_eq!(store.status().take_count, 1, "录到了一段时间");
    assert_eq!(
        store.takes.lock_or_recover()[0].summary.clips,
        0,
        "前提：投影确实把它全裁掉了（这就是此前的失效现场）"
    );
    assert!(
        store.has_material(),
        "有 take 就有素材 —— 否则静音录制后仲裁会掉到透传宿主原声"
    );
    assert!(
        store.raw_tape().is_some(),
        "原始磁带必须建得出来（全零，但语义正确）"
    );
}

/// Pressing record again after material exists: promote the old take, then start a new one.
#[test]
fn starting_again_finishes_the_previous_take_instead_of_extending_it() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.2_f32; 512].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    // Second press: the old take must be settled first, not extended by the new pass.
    store.start().unwrap();
    assert_eq!(store.status().take_count, 1);
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    let id = store.stop().unwrap();
    assert_eq!(store.status().take_count, 2);
    assert!(id >= 2);
}

/// Cancelling leaves no take.
#[test]
fn cancelling_leaves_no_take() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 1024].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 1024,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    store.cancel();
    assert_eq!(store.status().take_count, 0);
    assert!(!store.has_material());
}

/// Observation flags reflect what the host gave and need **no arming**. Regression: the
/// record button is gated by `canCapture` (= `saw_context`), and observing only after arming
/// left it grey on every host.
#[test]
fn observation_bits_record_what_the_host_did_without_being_armed() {
    let store = store();
    let status = store.status();
    assert!(!status.saw_context && !status.saw_input && !status.saw_offline);
    assert!(!status.host_playing);
    store.note_offline();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 256].into_boxed_slice());
    // Note: there is **no** `store.start()`; that is the regression point.
    store.observe(&InputBlock {
        start: 0,
        frames: 256,
        sample_rate: 48_000.0,
        planes: [Some(samples), None],
        playing: true,
    });
    let status = store.status();
    assert!(
        status.saw_context,
        "见过 ProcessContext 就必须记下来，否则录制按钮永远点不动"
    );
    assert!(status.saw_input && status.saw_offline);
    assert!(status.host_playing, "播放状态是实时读数");
    assert!(!store.is_armed(), "观察不该顺手把录制武装起来");
}

/// Playing state is a **live** reading: it must fall back after stopping.
#[test]
fn the_playing_reading_follows_the_host_instead_of_latching() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 16].into_boxed_slice());
    let block = InputBlock {
        start: 0,
        frames: 16,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    };
    store.observe(&block);
    assert!(store.status().host_playing);
    store.observe(&InputBlock {
        playing: false,
        ..block
    });
    assert!(!store.status().host_playing, "停止播放必须如实回落");
    // "Saw context" is **monotonic**: it describes history, not the present.
    assert!(store.status().saw_context);
}

/// Armed after recording while the host plays again is no longer "recording" (the old
/// `capture_started || host_playing` made the whole playback pass-through and hid the processed
/// result). In-place protection is kept: pass-through is needed only while capture really
/// writes. After recording and stopping, host playback is not "recording" either: `stop()`
/// clears `armed` (as do `cancel` / `clear` / capture stopping itself).
#[test]
fn stopping_recording_releases_the_output_to_the_result_again() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; 4096].into_boxed_slice());
    store.start().unwrap();
    store.on_block(InputBlock {
        start: 0,
        frames: 4096,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert!(store.is_recording(), "真的在写 ⇒ 录制中");
    store.stop().unwrap();
    // The host keeps playing (the user auditions right after recording).
    store.observe(&InputBlock {
        start: 999_999,
        frames: 16,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert!(store.host_playing(), "前提：宿主确实在播");
    assert!(
        !store.is_recording(),
        "停止之后必须把播放权交还给处理结果 —— armed 已被 `stop()` 清掉"
    );
}

/// When not recording, `on_block` changes no state (zero-cost early exit on the audio thread).
#[test]
fn an_unarmed_store_does_nothing_on_a_block() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 256].into_boxed_slice());
    assert_eq!(
        store.on_block(InputBlock {
            start: 0,
            frames: 256,
            sample_rate: 48_000.0,
            planes: [Some(samples), None],
            playing: true,
        }),
        CaptureBlockOutcome::Idle
    );
    assert_eq!(store.status().take_count, 0);
}

/// Options are clamped to a legal range (a typo must not become 0 s or 1e9 s). `0` is the
/// "unlimited" sentinel and is asserted separately from negatives.
#[test]
fn options_are_clamped_to_a_usable_range() {
    let store = CaptureStore::default();
    store.set_options(CaptureOptions {
        max_duration_sec: -5.0,
        segment_sec: 1e9,
        monitor: false,
        outside_passthrough: false,
    });
    let options = store.options();
    assert!(
        options.max_duration_sec >= 1.0,
        "负数（笔误）必须退回一个可用上限，不能变成 0 = 不限"
    );
    // Non-finite values fall back to the product default, never a fake 1 s limit.
    store.set_options(CaptureOptions {
        max_duration_sec: f64::NAN,
        ..options
    });
    assert_eq!(
        store.options().max_duration_sec,
        DEFAULT_MAX_DURATION_SEC,
        "笔误兜底必须落在产品默认值，不能把录制砍成 1 秒"
    );
    assert!(options.segment_sec <= 60.0);
    assert!(!options.monitor);
    assert!(!options.outside_passthrough);
    // Exactly 0 = unlimited: a real user choice, preserved.
    store.set_options(CaptureOptions {
        max_duration_sec: 0.0,
        ..options
    });
    assert_eq!(
        store.options().max_duration_sec,
        0.0,
        "0 必须原样保留为不限"
    );
    // Huge values are still clamped to the ceiling.
    store.set_options(CaptureOptions {
        max_duration_sec: 1e9,
        ..options
    });
    assert!(store.options().max_duration_sec <= 3600.0);
}

/// Temporary directory (one per case).
fn temp_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hfs-xfer-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn captured_segment() -> Segment {
    Segment {
        origin: 0,
        sample_rate: 48_000,
        planes: vec![vec![0.4_f32; 512], vec![0.4_f32; 512]],
        filled: 512,
        loss: crate::recorder::SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.4; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// A segment with a loop-region identity (geometry capture writes on rewind).
fn loop_segment(origin: i64, values: &[f32], loop_start: i64, loop_end: i64) -> Segment {
    Segment {
        origin,
        sample_rate: 48_000,
        planes: vec![values.to_vec(), values.to_vec()],
        filled: values.len(),
        loss: crate::recorder::SegmentLoss::First,
        loop_start: Some(loop_start),
        loop_end: Some(loop_end),
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

fn take_with(id: u64, segments: Vec<Segment>) -> CaptureTake {
    let content_hash = sidecar::content_hash(&segments);
    CaptureTake {
        id,
        epoch: 1,
        sample_rate: 48_000,
        content_id: content_id_for_hash(&content_hash),
        content_hash,
        summary: timeline::TimelineSummary::default(),
        segments,
        pre_roll_frames: 0,
        sidecar: None,
    }
}

/// FL shape: two loop laps yield 1 clip and 1 synthesized source at the store level.
#[test]
fn a_loop_recording_exposes_one_clip_and_one_composite_source() {
    let store = store();
    *store.takes.lock_or_recover() = vec![take_with(
        1,
        vec![
            loop_segment(0, &[1.0; 100], 0, 100),
            loop_segment(0, &[2.0; 40], 0, 100),
        ],
    )];
    store.bump_revision();

    let (timeline, regions, sources) = store.render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "同一个循环区域只应有一个 Clip");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1, "被合成消费的普通带不应再发布");
    assert!(sources.contains_key("capture://loop/0/100"));

    let (session, session_sources) = store.session_timeline();
    assert_eq!(session.clips.len(), 1);
    assert_eq!(session_sources.len(), 1);
    // The status bar reads the same projection summary: 2 laps show as 1 clip.
    assert_eq!(store.material_summary().expect("有素材").clips, 1);

    // Raw tape: length = region length; first 40 frames from lap 2, the rest from lap 1.
    let raw = store.raw_tape().expect("有素材就有原始带");
    assert_eq!(raw.left.len(), 100);
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..], &[1.0; 60]);
}

/// The synthesized source's fingerprint must change with a new lap, or the analysis cache
/// would hit stale results.
#[test]
fn a_new_loop_pass_changes_the_composite_source_fingerprint() {
    let store = store();
    // Two complete laps first: a synthesized source exists (a single segment is not synthesized).
    *store.takes.lock_or_recover() = vec![take_with(
        1,
        vec![
            loop_segment(0, &[1.0; 100], 0, 100),
            loop_segment(0, &[1.0; 100], 0, 100),
        ],
    )];
    store.bump_revision();
    let before = store
        .content_fingerprints()
        .get("capture://loop/0/100")
        .copied()
        .expect("合成源必须有指纹");

    // Another lap: same region, only the first 40 frames, but different content (2.0).
    store
        .takes
        .lock_or_recover()
        .push(take_with(2, vec![loop_segment(0, &[2.0; 40], 0, 100)]));
    store.bump_revision();
    let after = store
        .content_fingerprints()
        .get("capture://loop/0/100")
        .copied()
        .expect("合成源必须有指纹");
    assert_ne!(before, after, "合成 PCM 变了，缓存键必须变");
}

/// A plain take's fingerprint depends on content only and is reused across take numbers.
#[test]
fn the_content_fingerprint_of_a_plain_take_is_content_addressed() {
    let first = take_with(1, vec![captured_segment()]);
    let second = take_with(99, vec![captured_segment()]);
    let first_stamp = content_fingerprint_of_take(&first);
    let second_stamp = content_fingerprint_of_take(&second);
    assert_eq!(
        first_stamp, second_stamp,
        "同内容不同 take 号必须命中同一指纹"
    );
    let mut changed = captured_segment();
    changed.planes[0][0] = 0.9;
    let changed_stamp = content_fingerprint_of_take(&take_with(1, vec![changed]));
    assert_ne!(first_stamp, changed_stamp);
}

/// The recording survives a restart: the manifest points at the sidecar and restore can render
/// at once. The acceptance test of persistence: the restore path must read segments back,
/// rebuild the timeline and make `has_material` true.
#[test]
fn a_manifest_restores_takes_from_their_sidecars() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 5, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 5, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store.restore_manifest(&manifest).unwrap();
    assert_eq!(store.status().take_count, 1);
    assert_eq!(store.latest_take(), Some(5));
    assert!(store.has_material(), "恢复之后必须立刻可渲染");
    let (timeline, regions, sources) = store.render_input().expect("恢复的 take 应当可用");
    assert_eq!(timeline.clips.len(), 1);
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A missing sidecar skips **only that take**; the others restore normally (per-entry
/// degradation: one missing file must not fail the whole manifest).
#[test]
fn a_missing_sidecar_is_skipped_without_losing_the_other_takes() {
    let dir = temp_dir();
    let present = sidecar::write(&dir, 1, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [
            { "id": 1, "sidecar": present.to_string_lossy(), "active": true },
            { "id": 2, "sidecar": dir.join("gone.hfx").to_string_lossy(), "active": false },
        ],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();
    assert_eq!(store.status().take_count, 1, "只有存在的那个 take 被恢复");
    assert_eq!(store.latest_take(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audio in the manifest but absent locally must be reported, with the geometry recorded at
/// record time (the only information left about how much was lost and from where, since the
/// file is gone).
#[test]
fn a_manifest_entry_whose_sidecar_is_gone_is_reported_not_just_logged() {
    let dir = temp_dir();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{
            "id": 3,
            "sidecar": dir.join("moved-to-another-machine.hfscap").to_string_lossy(),
            "active": true,
            "sampleRate": 48_000,
            "frames": 96_000,
            "startSec": 1.5,
            "endSec": 3.5,
        }],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();

    assert_eq!(store.status().take_count, 0, "文件不在 ⇒ 没有 take 可恢复");
    let missing = store.missing_captures();
    assert_eq!(missing.len(), 1, "缺失必须被记下来，而不是只写一行日志");
    assert_eq!(missing[0].id, 3);
    assert_eq!(
        missing[0].frames, 96_000,
        "帧数来自清单（文件没了就问不到了）"
    );
    assert_eq!(missing[0].sample_rate, 48_000);
    assert_eq!(missing[0].start_sec, Some(1.5));
    assert_eq!(missing[0].end_sec, Some(3.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fully successful restore leaves no "missing" record (the UI would warn forever).
#[test]
fn a_clean_restore_reports_no_missing_captures() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 4, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 4, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();
    assert!(store.missing_captures().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A take recorded after restore must not reuse an existing id (it would overwrite a sidecar).
#[test]
fn restoring_bumps_the_take_id_allocator_past_the_restored_ids() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 9, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 9, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store.restore_manifest(&manifest).unwrap();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.3_f32; 256].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 256,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    let id = store.stop().unwrap();
    assert!(id > 9, "新 take 号必须跳过已恢复的 9，实际 {id}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty or malformed manifest is not an error (old projects have no such section).
#[test]
fn an_empty_or_absent_manifest_is_not_an_error() {
    let store = CaptureStore::default();
    assert!(store.restore_manifest(&serde_json::json!({})).is_ok());
    assert!(store
        .restore_manifest(&serde_json::json!({ "version": 1, "takes": [] }))
        .is_ok());
    assert_eq!(store.status().take_count, 0);
}

/// Synthesized playback regions must agree with the clip's source window (downstream geometry
/// validation would reject the whole thing).
#[test]
fn synthesized_regions_describe_the_clips_exactly() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.3_f32; 2048].into_boxed_slice());
    for index in 0..3_i64 {
        store.on_block(InputBlock {
            start: index * 2048,
            frames: 2048,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    store.stop().unwrap();
    let (timeline, regions, sources) = store.render_input().unwrap();
    assert_eq!(regions.len(), timeline.clips.len());
    for (region, clip) in regions.iter().zip(&timeline.clips) {
        assert!((region.start_in_playback_time - clip.start_sec).abs() < 1e-9);
        assert!((region.duration_in_playback_time - clip.length_sec).abs() < 1e-9);
        // 1:1: modification-domain length == playback-domain length.
        assert!(
            (region.duration_in_modification_time - region.duration_in_playback_time).abs() < 1e-9
        );
        assert!(
            sources.contains_key(&region.audio_source_persistent_id),
            "区间引用的源必须存在，否则渲染整份失败"
        );
    }
}
