use super::*;
use crate::state::ClipTake;
use hifishifter_kernel::channel_decision::ChannelDecisionRecord;
use hifishifter_kernel::channel_policy::ChannelScanOutcome;
use hifishifter_kernel::config::ChannelImportPolicy;

/// Write a temporary WAV; `identical = true` gives L == R (fake stereo).
fn write_wav(name: &str, identical: bool, seconds: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("hifishifter_channel_scan_test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&path, spec).expect("wav");
    for i in 0..(44_100 * seconds) {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        writer.write_sample(v).expect("l");
        writer
            .write_sample(if identical { v } else { -v })
            .expect("r");
    }
    writer.finalize().expect("finalize");
    path
}

/// Build a one-clip, one-take timeline whose take points at `source`.
fn timeline_with_take(source: Option<&std::path::Path>) -> crate::state::TimelineState {
    let mut tl = crate::state::TimelineState::default();
    let track = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track),
        Some("V".to_string()),
        Some(0.0),
        Some(1.0),
        source.map(|p| p.to_string_lossy().to_string()),
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).expect("clip");
    clip.sync_take_from_flat();
    for take in &mut clip.takes {
        take.channel_mode = 0;
        take.channel_decision = None;
    }
    tl
}

/// Run collect, decide, write back; returns the write-back stats.
fn run_once(
    state: &AppState,
    policy: &ChannelImportPolicy,
    generation: Option<u64>,
) -> Option<ApplyStats> {
    let targets = {
        let tl = state.timeline.lock_or_recover();
        collect_targets(&tl, None, policy, false, true)
    };
    let planned = plan(targets.targets, policy, false);
    apply_planned(state, &planned, generation, false)
}

fn take0(state: &AppState) -> ClipTake {
    let tl = state.timeline.lock_or_recover();
    tl.clips[0].takes[0].clone()
}

#[test]
fn an_active_take_without_its_own_path_uses_the_clip_projection() {
    // Regression ("audible but unscannable"): render/engine read `Clip.source_path` while the
    // scan used to read only the take's own fields; when they drift apart the scan sees no
    // source and silently does nothing.
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/x.wav")));
    // The take-side path is missing but the clip projection (what render reads) remains.
    tl.clips[0].takes[0].source_path = None;
    assert_eq!(
        tl.clips[0].source_path().as_deref(),
        Some("C:/audio/x.wav"),
        "前提：投影里仍有源（渲染路径看得到）"
    );

    let selection = collect_targets(&tl, None, &policy, true, true);
    assert_eq!(selection.targets.len(), 1, "投影里有源的 Take 必须仍是候选");
    assert_eq!(
        selection.targets[0].source_path.as_deref(),
        Some("C:/audio/x.wav"),
        "候选必须按渲染语义取到源路径"
    );
    assert_eq!(selection.eligibility.skipped_no_source, 0);
}

#[test]
fn an_inactive_take_without_its_own_path_is_not_borrowed_from_the_active_one() {
    // The reverse matters too: an inactive take must not fall back to the projection (it is
    // the active take's path; borrowing it would decide folds on the wrong file).
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/active.wav")));
    let active_id = {
        let clip = &mut tl.clips[0];
        clip.sync_take_from_flat();
        let active_id = clip.takes[0].id.clone();
        let mut inactive = clip.takes[0].clone();
        inactive.id = "take_inactive".into();
        inactive.source_path = None;
        clip.takes.push(inactive);
        active_id
    };
    let selection = collect_targets(&tl, None, &policy, true, true);
    assert_eq!(selection.targets.len(), 1, "只有 active Take 是候选");
    assert_eq!(selection.targets[0].take_id, active_id);
    assert_eq!(
        selection.eligibility.skipped_no_source, 1,
        "无源的 inactive Take 必须记成'没有音频源'"
    );
}

#[test]
fn a_clip_with_no_take_records_is_still_scannable_and_folds() {
    // With empty `takes` the projection is the only take (same rule as
    // `sync_take_from_flat`); it is not "no audio" since render still plays it.
    let policy = ChannelImportPolicy::default();
    let path = write_wav("projected_only.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
        tl.clips[0].takes.clear();
        tl.clips[0].active_take_id = None;
        assert!(tl.clips[0].source_path().is_some(), "投影里仍有音频源");
    }

    let selection = {
        let tl = state.timeline.lock_or_recover();
        collect_targets(&tl, None, &policy, true, true)
    };
    assert_eq!(selection.targets.len(), 1, "投影即唯一 Take，必须可被扫描");

    let planned = plan(selection.targets, &policy, true);
    let stats = apply_planned(&state, &planned, None, true).expect("apply");
    assert_eq!(stats.folded, 1, "写回前会物化 Take，折叠必须真正落地");
    {
        let tl = state.timeline.lock_or_recover();
        assert_eq!(tl.clips[0].takes.len(), 1);
        assert_eq!(tl.clips[0].takes[0].channel_mode, 2);
        assert_eq!(tl.clips[0].channel_mode(), 2, "投影也要同步");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_blank_source_path_counts_as_having_no_source() {
    // A blank path means "no source", not "unreadable": it used to pass `is_none()`, get
    // retried as Pending forever and hide the real reason in the report.
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/z.wav")));
    tl.clips[0].takes[0].source_path = Some("   ".into());
    tl.clips[0].set_source_path(None);
    let selection = collect_targets(&tl, None, &policy, true, true);
    assert!(selection.targets.is_empty());
    assert_eq!(selection.eligibility.skipped_no_source, 1);
}

#[test]
fn eligibility_explains_a_zero_candidate_result() {
    // "0 takes" must be explainable: selection mismatch, no audio source and user seal used
    // to look identical in the UI.
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/a.wav")));
    let track = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track),
        Some("M".into()),
        Some(2.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let track = tl.tracks[0].id.clone();
    let id = tl.add_clip(
        Some(track),
        Some("S".into()),
        Some(4.0),
        Some(1.0),
        Some("C:/audio/s.wav".into()),
        Default::default(),
    );
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == id).expect("clip");
        clip.sync_take_from_flat();
        clip.takes[0].channel_decision = Some(ChannelDecisionRecord::user(3));
    }

    let selection = collect_targets(&tl, None, &policy, true, true);
    assert_eq!(selection.eligibility.project_clips, 3);
    assert_eq!(selection.eligibility.matched_clips, 3);
    assert_eq!(selection.eligibility.takes_seen, 3);
    assert_eq!(selection.eligibility.skipped_no_source, 1);
    assert_eq!(selection.eligibility.skipped_user_seal, 1);
    assert_eq!(selection.targets.len(), 1, "只有一个真正可扫的 Take");

    // A selection that does not match the backend gives matched_clips == 0, a different cause.
    let none: std::collections::HashSet<String> =
        ["does_not_exist".to_string()].into_iter().collect();
    let unmatched = collect_targets(&tl, Some(&none), &policy, true, true);
    assert_eq!(unmatched.eligibility.matched_clips, 0);
    assert_eq!(
        unmatched.eligibility.project_clips, 3,
        "工程非空 ⇒ 这是'范围对不上'而不是'工程是空的'"
    );
    assert!(unmatched.targets.is_empty());
}

#[test]
fn the_explicit_scan_overrides_a_user_seal_but_the_automatic_one_does_not() {
    // An explicit "scan fake stereo and convert" is a newer, more specific instruction and
    // must not be blocked by an old channel-mode setting; automatic scans must never
    // silently overturn the user's choice.
    let policy = ChannelImportPolicy::default();
    let path = write_wav("sealed_explicit.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
        tl.clips[0].takes[0].channel_decision = Some(ChannelDecisionRecord::user(0));
    }

    let automatic = {
        let tl = state.timeline.lock_or_recover();
        collect_targets(&tl, None, &policy, true, true)
    };
    assert!(automatic.targets.is_empty(), "自动扫描必须让路");
    assert_eq!(automatic.eligibility.skipped_user_seal, 1);

    let explicit = {
        let tl = state.timeline.lock_or_recover();
        collect_targets(&tl, None, &policy, true, false)
    };
    assert_eq!(explicit.targets.len(), 1, "显式命令不被旧设置挡掉");
    assert_eq!(explicit.eligibility.overrode_user_seal, 1);
    assert_eq!(explicit.eligibility.skipped_user_seal, 0);

    // And the fold really lands (one undo step reverts it).
    let planned = plan(explicit.targets, &policy, true);
    let stats = apply_planned(&state, &planned, None, true).expect("apply");
    assert_eq!(stats.folded, 1);
    assert_eq!(take0(&state).channel_mode, 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn sealed_user_choice_is_never_a_candidate() {
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/x.wav")));
    tl.clips[0].takes[0].channel_decision = Some(ChannelDecisionRecord::user(0));
    let targets = collect_targets(&tl, None, &policy, false, true).targets;
    assert!(targets.is_empty(), "用户封印的 Take 不得进入候选");
    // A manual re-scan (include_settled) skips it as well.
    assert!(collect_targets(&tl, None, &policy, true, true)
        .targets
        .is_empty());
}

#[test]
fn the_explicit_scan_detects_even_when_the_import_policy_is_off() {
    // Regression: the explicit command used to apply the import policy's mode directly, so
    // "do not auto-convert" silently turned it into a no-op.
    let path = write_wav("explicit_off.wav", true, 1);
    let tl = timeline_with_take(Some(&path));
    let stored = ChannelImportPolicy {
        mode: "off".into(),
        ..Default::default()
    };

    // Automatic path: off means no decision ("do not auto-convert").
    let auto = plan(
        collect_targets(&tl, None, &stored, false, true).targets,
        &stored,
        false,
    );
    assert!(
        auto.iter().all(|p| p.resolution.mode.is_none()),
        "off 时自动扫描不得折叠"
    );

    // Explicit command: forced-detection semantics, so fake stereo must be detected and folded.
    let scan_policy = stored.for_explicit_scan();
    let explicit = plan(
        collect_targets(&tl, None, &scan_policy, true, true).targets,
        &scan_policy,
        false,
    );
    assert_eq!(explicit[0].outcome, ChannelScanOutcome::FakeStereo);
    assert_eq!(explicit[0].resolution.mode, Some(2), "显式扫描必须能折叠");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_explicit_scan_never_folds_true_stereo_under_always_mono() {
    // Regression: with the import policy "convert all to mono" the explicit scan used to fold
    // indiscriminately; a "scan fake stereo" command must not fold true stereo.
    let path = write_wav("explicit_forced.wav", false, 1);
    let tl = timeline_with_take(Some(&path));
    let stored = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    let scan_policy = stored.for_explicit_scan();
    let planned = plan(
        collect_targets(&tl, None, &scan_policy, true, true).targets,
        &scan_policy,
        false,
    );
    assert_eq!(planned[0].outcome, ChannelScanOutcome::TrueStereo);
    assert_eq!(
        planned[0].resolution.mode, None,
        "显式扫描必须按检测结果行事，不得无差别折叠真立体声"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn source_less_takes_are_out_of_scope() {
    let policy = ChannelImportPolicy::default();
    let tl = timeline_with_take(None);
    assert!(
        collect_targets(&tl, None, &policy, false, true)
            .targets
            .is_empty(),
        "无源 Take（MIDI / 空白 Clip）不属于声道折叠的适用范围"
    );
}

#[test]
fn a_take_that_could_not_be_read_is_retried_on_the_next_pass() {
    // Core of "misses are no longer permanent": unreadable once means pending, so the take
    // stays a candidate next round (the old code left it at channel_mode = 0 forever).
    let policy = ChannelImportPolicy::default();
    let missing = std::path::Path::new("C:/definitely/missing.wav");
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(missing));
    }

    let stats = run_once(&state, &policy, None).expect("apply");
    assert_eq!(stats.pending, 1);
    assert_eq!(stats.folded, 0);
    assert_eq!(take0(&state).channel_mode, 0);
    assert!(take0(&state).channel_decision.expect("record").is_pending());

    // Second round: still a candidate (unlike a settled true-stereo take, which is skipped).
    let tl = state.timeline.lock_or_recover();
    assert_eq!(
        collect_targets(&tl, None, &policy, false, true)
            .targets
            .len(),
        1,
        "pending 的 Take 必须保持可重试"
    );
}

#[test]
fn a_settled_verdict_is_not_rejudged() {
    // Settled with unchanged context: adopt without decoding (reuse across sessions).
    let policy = ChannelImportPolicy::default();
    let path = write_wav("settled_true.wav", false, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
    }

    let stats = run_once(&state, &policy, None).expect("apply");
    assert_eq!(stats.recorded, 1, "真立体声要落档案");
    assert_eq!(stats.folded, 0);

    let tl = state.timeline.lock_or_recover();
    assert!(
        collect_targets(&tl, None, &policy, false, true)
            .targets
            .is_empty(),
        "已定论的 Take 不该再进候选（否则每次打开都重解码）"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_fake_stereo_file_is_folded_and_recorded() {
    let policy = ChannelImportPolicy::default();
    let path = write_wav("scan_fake.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
    }

    let stats = run_once(&state, &policy, None).expect("apply");
    assert_eq!(stats.folded, 1);
    let take = take0(&state);
    assert_eq!(take.channel_mode, 2, "假立体声应折叠为 MonoMix");
    assert!(!take.channel_decision.expect("record").is_pending());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_stale_generation_discards_the_whole_batch() {
    // After a project switch, an in-flight scan must not write into same-id takes.
    let policy = ChannelImportPolicy::default();
    let path = write_wav("stale_gen.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
    }

    let stale = current_generation().wrapping_sub(1);
    assert!(
        run_once(&state, &policy, Some(stale)).is_none(),
        "世代号不匹配必须整体放弃"
    );
    assert_eq!(take0(&state).channel_mode, 0, "不得写入任何东西");
    assert_eq!(take0(&state).channel_decision, None);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn trimming_the_consumption_region_invalidates_the_verdict() {
    // A verdict covers only the consumed range: a changed range must be re-decided (else a
    // trimmed clip would reuse the old range's conclusion).
    let policy = ChannelImportPolicy::default();
    let path = write_wav("region_stale.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
    }
    run_once(&state, &policy, None).expect("first pass");

    {
        let tl = state.timeline.lock_or_recover();
        assert!(collect_targets(&tl, None, &policy, false, true)
            .targets
            .is_empty());
    }
    {
        let mut tl = state.timeline.lock_or_recover();
        tl.clips[0].set_source_start_sec(0.25);
        tl.clips[0].set_source_end_sec(0.75);
        tl.clips[0].sync_take_from_flat();
    }
    let tl = state.timeline.lock_or_recover();
    assert_eq!(
        collect_targets(&tl, None, &policy, false, true)
            .targets
            .len(),
        1,
        "消费区间变了 ⇒ 旧结论失效，必须重判"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn manual_rescan_leaves_exactly_one_undo_step() {
    // Manual scans must be undoable (background migration leaves no step). This covers the
    // undo path itself, which snapshots while **holding the timeline lock** (a mistake
    // self-deadlocks).
    let policy = ChannelImportPolicy::default();
    let path = write_wav("manual_undo.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
    }
    let depth_before = state.history_depths().0;

    let targets = {
        let tl = state.timeline.lock_or_recover();
        // A manual re-scan re-decides settled takes too.
        collect_targets(&tl, None, &policy, true, true).targets
    };
    let planned = plan(targets, &policy, true);
    let stats = apply_planned(&state, &planned, None, true).expect("apply");
    assert_eq!(stats.folded, 1);
    assert!(stats.applied.len() == 1, "报告要能逐条回填 applied_mode");
    assert_eq!(take0(&state).channel_mode, 2);
    assert!(
        state.history_depths().0 > depth_before,
        "手动扫描必须留下可撤销的一步"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_noop_pass_leaves_no_empty_undo_step() {
    // The undo point is lazy: when the verdict says "fold" but the take is already in the
    // target mode the write is a no-op and must not leave an empty undo step.
    let policy = ChannelImportPolicy::default();
    let path = write_wav("noop_undo.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
        // Already in the target mode, record settled.
        tl.clips[0].takes[0].channel_mode = 2;
        tl.clips[0].set_channel_mode(2);
    }
    let depth_before = state.history_depths().0;

    let targets = {
        let tl = state.timeline.lock_or_recover();
        collect_targets(&tl, None, &policy, true, true).targets
    };
    let planned = plan(targets, &policy, true);
    let stats = apply_planned(&state, &planned, None, true).expect("apply");
    assert_eq!(stats.folded, 0);
    assert_eq!(
        state.history_depths().0,
        depth_before,
        "全是 no-op 时不得留下空撤销步"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn collect_targets_honours_a_clip_filter() {
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/x.wav")));
    // Add one more clip.
    let track = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track),
        Some("W".to_string()),
        Some(2.0),
        Some(1.0),
        Some("C:/y.wav".to_string()),
        Default::default(),
    );
    let only_first: std::collections::HashSet<String> =
        [tl.clips[0].id.clone()].into_iter().collect();
    assert_eq!(
        collect_targets(&tl, Some(&only_first), &policy, false, true)
            .targets
            .len(),
        1
    );
}
