use super::*;
use crate::config::ChannelImportPolicy;

/// Test helper: runs the production "decide outside the lock -> apply inside" steps; returns
/// whether the channel mode really changed.
fn resolve(take: &mut ClipTake, policy: &ChannelImportPolicy) -> bool {
    let resolution = precompute_take_decision(take, policy);
    apply_resolution(take, resolution).mode_changed
}

/// Same, but returns the full outcome (to assert the decision record).
fn resolve_full(take: &mut ClipTake, policy: &ChannelImportPolicy) -> AppliedResolution {
    let resolution = precompute_take_decision(take, policy);
    apply_resolution(take, resolution)
}

/// A blank take built through the real `add_clip` path (avoids literal drift).
fn blank_take() -> ClipTake {
    let mut tl = crate::state::TimelineState::default();
    let track = tl.tracks.first().map(|t| t.id.clone());
    let id = tl.add_clip(
        track,
        Some("t".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == id).expect("clip");
    clip.sync_take_from_flat();
    clip.takes[0].clone()
}

fn take_with(path: Option<&str>, channels: Option<u16>) -> ClipTake {
    let mut take = blank_take();
    take.source_path = path.map(|p| p.to_string());
    take.source_channels = channels;
    take.source_start_sec = 0.0;
    take.source_end_sec = 10.0;
    take
}

/// A real asset already in the repository (shared with the `stereo_detect` tests).
fn demo_mp3_path() -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    path.is_file().then_some(path)
}

#[test]
fn interactive_decisions_are_signed_with_the_short_container_budget() {
    // Interactive paths (import / paste / source swap) must default to the short container
    // budget. The record signature includes the budget, so assert on it: with the long budget
    // the signature would equal the background scan's, and the two must stay distinguishable.
    let policy = ChannelImportPolicy::default();
    let short_sig = policy
        .detect_options()
        .with_container_budget_sec(crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC)
        .signature();
    let long_sig = policy.detect_options().signature();
    assert_ne!(short_sig, long_sig, "短预算与长预算必须产出不同签名");

    let resolution = precompute_decision(
        Some(std::path::Path::new("C:/definitely/missing.wav")),
        Some(2),
        None,
        &policy,
    );
    let record = resolution
        .record
        .expect("Pending 也必须记账（否则无法重试）");
    assert_eq!(record.policy_sig, short_sig, "交互式判定必须带短预算签名");
}

#[test]
fn grouped_decisions_match_per_item_decisions() {
    // Grouping is only I/O organization, not another decision semantics: outcomes and records
    // must equal per-item decisions field by field.
    let policy = ChannelImportPolicy::default();
    let Some(demo) = demo_mp3_path() else {
        return;
    };
    let paths: Vec<Option<std::path::PathBuf>> = vec![
        None,
        Some(demo.clone()),
        Some(std::path::PathBuf::from("C:/definitely/missing.wav")),
        Some(demo.clone()),
        Some(std::path::PathBuf::from("C:/definitely/missing.wav")),
    ];
    let requests: Vec<ScanRequest<'_>> = paths
        .iter()
        .map(|path| ScanRequest {
            source_path: path.as_deref(),
            source_channels: None,
            region: None,
        })
        .collect();

    let grouped = precompute_decisions_grouped(&requests, &policy);
    assert_eq!(grouped.len(), requests.len());

    for (index, request) in requests.iter().enumerate() {
        let single = precompute_decision(
            request.source_path,
            request.source_channels,
            request.region,
            &policy,
        );
        assert_eq!(
            grouped[index], single,
            "第 {index} 条的分组落点必须与逐条判定一致"
        );
    }
}

#[test]
fn grouped_decisions_agree_across_references_to_one_source() {
    // Several references to one source are normal in batch creation; dedup may only save
    // decoding, never give one reference a different outcome.
    let policy = ChannelImportPolicy::default();
    let Some(demo) = demo_mp3_path() else {
        return;
    };
    let requests: Vec<ScanRequest<'_>> = (0..3)
        .map(|_| ScanRequest {
            source_path: Some(demo.as_path()),
            source_channels: None,
            region: None,
        })
        .collect();

    let grouped = precompute_decisions_grouped(&requests, &policy);
    assert_eq!(grouped.len(), 3);
    assert_eq!(grouped[0], grouped[1], "同一素材的引用必须得到同一落点");
    assert_eq!(grouped[1], grouped[2], "同一素材的引用必须得到同一落点");
}

#[test]
fn off_mode_never_converts() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy {
        mode: "off".into(),
        ..Default::default()
    };
    assert!(!resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 0);
}

#[test]
fn always_mono_converts_without_decoding() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    assert!(resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 2);
}

#[test]
fn always_mono_honors_target_mode() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        mono_target_mode: 3,
        ..Default::default()
    };
    assert!(resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 3);
}

#[test]
fn mono_source_is_left_alone_in_smart_mode() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(1));
    let policy = ChannelImportPolicy::default(); // smart
    assert!(!resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 0);
}

#[test]
fn missing_file_yields_no_conversion_in_smart_mode() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy::default();
    assert!(!resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 0);
}

#[test]
fn no_source_path_is_left_alone() {
    // A take without an audio source (MIDI / blank clip) is out of scope: not even alwaysMono
    // touches it, and no record is left (or it would pose as "unreadable" and retry forever).
    let mut take = take_with(None, Some(2));
    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    let applied = resolve_full(&mut take, &policy);
    assert!(!applied.any());
    assert_eq!(take.channel_mode, 0);
    assert_eq!(take.channel_decision, None);
}

#[test]
fn pending_records_are_marked_for_retry() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy::default();
    let applied = resolve_full(&mut take, &policy);
    assert!(applied.record_changed, "必须落下判定档案");
    assert!(!applied.mode_changed, "读不到时不得改模式");
    assert!(
        take.channel_decision.expect("record").is_pending(),
        "读不到必须记成 pending"
    );
}

#[test]
fn probe_failure_is_pending_not_mono() {
    // Regression: an unprobeable channel count (unreadable file) was once skipped silently as
    // "mono", so fake-stereo material was never decoded or retried.
    let outcome = scan_source(
        Some(std::path::Path::new("C:/definitely/missing.wav")),
        None,
        None,
        &ChannelImportPolicy::default(),
    );
    assert_eq!(outcome, ChannelScanOutcome::Pending);
    assert_ne!(outcome, ChannelScanOutcome::MonoSource);
}

#[test]
fn off_policy_leaves_no_record() {
    // Policy off must leave no "we looked" trace, or takes count as decided once it is on.
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy {
        mode: "off".into(),
        ..Default::default()
    };
    let applied = resolve_full(&mut take, &policy);
    assert!(!applied.any());
    assert_eq!(take.channel_decision, None);
}

#[test]
fn user_seal_is_never_touched_by_the_policy() {
    // A take the user set explicitly: the automatic scan must never touch it.
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    take.channel_decision = Some(ChannelDecisionRecord::user(0));
    take.channel_mode = 0;
    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    // `precompute_take_decision` does no candidate filtering (that is `collect_targets`), so
    // assert the filtering criterion directly.
    let ctx = DecisionContext::for_take(&take, &policy.detect_options());
    assert!(!crate::channel_decision::needs_auto_scan(
        take.channel_decision,
        take.source_file_fingerprint,
        ctx.policy_sig,
        ctx.region_q,
    ));
}

#[test]
fn smart_mode_folds_a_real_fake_stereo_file() {
    let dir = std::env::temp_dir().join("hifishifter_channel_policy_test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fake.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();

    let mut take = take_with(Some(path.to_str().unwrap()), Some(2));
    let policy = ChannelImportPolicy::default();
    assert!(resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 2);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn smart_mode_keeps_a_true_stereo_file() {
    let dir = std::env::temp_dir().join("hifishifter_channel_policy_test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("true.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(-v).unwrap();
    }
    w.finalize().unwrap();

    let mut take = take_with(Some(path.to_str().unwrap()), Some(2));
    let policy = ChannelImportPolicy::default();
    assert!(!resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 0);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn apply_resolution_is_idempotent() {
    let mut take = take_with(None, Some(2));
    let ctx =
        DecisionContext::for_region(None, None, &crate::stereo_detect::DetectOptions::default());
    let fold = ChannelScanOutcome::FakeStereo.resolution(&ChannelImportPolicy::default(), ctx);
    assert!(apply_resolution(&mut take, fold).mode_changed);
    assert_eq!(take.channel_mode, 2);
    assert!(!apply_resolution(&mut take, fold).any());
}

#[test]
fn apply_resolution_noop_leaves_everything_alone() {
    let mut take = take_with(None, Some(2));
    take.channel_mode = 1;
    assert!(!apply_resolution(&mut take, ChannelResolution::NOOP).any());
    assert_eq!(take.channel_mode, 1);
    assert_eq!(take.channel_decision, None);
}

#[test]
fn apply_resolution_normalizes_out_of_range_mode() {
    let mut take = take_with(None, Some(2));
    take.channel_mode = 1;
    let resolution = ChannelResolution {
        mode: Some(99),
        record: None,
    };
    assert!(apply_resolution(&mut take, resolution).mode_changed);
    assert_eq!(take.channel_mode, 0, "越界模式回落 Normal");
    assert!(!apply_resolution(&mut take, resolution).any(), "幂等");
}

#[test]
fn record_only_resolution_does_not_touch_the_mode() {
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    take.channel_mode = 1;
    let applied = resolve_full(&mut take, &ChannelImportPolicy::default());
    assert!(!applied.mode_changed, "读不到时不得改模式");
    assert_eq!(take.channel_mode, 1, "既有模式必须原样保留");
}

#[test]
fn consumption_region_ignores_degenerate_windows() {
    let mut take = take_with(None, Some(2));
    take.source_start_sec = 0.0;
    take.source_end_sec = 0.0;
    assert_eq!(take_consumption_region(&take), None, "零长度窗口按整文件");
    take.source_start_sec = 5.0;
    take.source_end_sec = 2.0;
    assert_eq!(take_consumption_region(&take), None, "反向窗口按整文件");
    take.source_end_sec = 6.0;
    assert_eq!(take_consumption_region(&take), Some((5.0, 6.0)));
}

#[test]
fn resolve_clip_takes_counts_changes() {
    let mut tl = crate::state::TimelineState::default();
    let track = tl.tracks.first().map(|t| t.id.clone());
    let id = tl.add_clip(
        track,
        Some("t".into()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == id).expect("clip");
    clip.sync_take_from_flat();

    let mut a = take_with(Some("C:/a.wav"), Some(2));
    a.id = "a".into();
    let mut b = take_with(Some("C:/b.wav"), Some(1));
    b.id = "b".into();
    clip.takes = vec![a, b];
    clip.active_take_id = Some("a".into());

    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    assert_eq!(resolve_clip_takes_channel_mode(clip, &policy), 1);
    assert_eq!(clip.takes[0].channel_mode, 2);
    assert_eq!(clip.takes[1].channel_mode, 0);
}

#[test]
fn scan_outcome_reports_the_reason_and_derives_the_resolution() {
    let smart = ChannelImportPolicy::default();
    let forced = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        mono_target_mode: 4,
        ..Default::default()
    };
    let ctx = DecisionContext::for_region(None, None, &smart.detect_options());

    assert_eq!(
        ChannelScanOutcome::FakeStereo.resolution(&smart, ctx).mode,
        Some(2)
    );
    assert_eq!(
        ChannelScanOutcome::ForcedMono.resolution(&forced, ctx).mode,
        Some(4),
        "目标模式取自策略"
    );
    // All other verdicts leave the mode alone but STILL record (so "unreadable" can retry).
    for keep in [
        ChannelScanOutcome::MonoSource,
        ChannelScanOutcome::TrueStereo,
        ChannelScanOutcome::Pending,
    ] {
        let resolution = keep.resolution(&smart, ctx);
        assert_eq!(resolution.mode, None, "{keep:?}");
        assert!(resolution.record.is_some(), "{keep:?} 必须落下档案");
    }
    for noop in [ChannelScanOutcome::PolicyOff, ChannelScanOutcome::NoSource] {
        let resolution = noop.resolution(&smart, ctx);
        assert_eq!(resolution.mode, None, "{noop:?}");
        assert!(resolution.record.is_none(), "{noop:?} 不该留下痕迹");
    }
    // Even a "fake stereo" verdict must not fold or record when the policy is off.
    assert_eq!(
        ChannelScanOutcome::FakeStereo.resolution(
            &ChannelImportPolicy {
                mode: "off".into(),
                ..Default::default()
            },
            ctx
        ),
        ChannelResolution::NOOP
    );
    assert_eq!(ChannelScanOutcome::PolicyOff.as_str(), "policyOff");
    assert_eq!(ChannelScanOutcome::NoSource.as_str(), "noSource");
    assert_eq!(ChannelScanOutcome::FakeStereo.as_str(), "fakeStereo");
    assert_eq!(ChannelScanOutcome::TrueStereo.as_str(), "trueStereo");
    assert_eq!(ChannelScanOutcome::MonoSource.as_str(), "mono");
    assert_eq!(ChannelScanOutcome::ForcedMono.as_str(), "forcedMono");
    assert_eq!(ChannelScanOutcome::Pending.as_str(), "pending");
}

#[test]
fn scan_source_distinguishes_the_reasons() {
    let missing = std::path::Path::new("C:/definitely/missing.wav");
    assert_eq!(
        scan_source(
            Some(missing),
            Some(2),
            None,
            &ChannelImportPolicy {
                mode: "off".into(),
                ..Default::default()
            }
        ),
        ChannelScanOutcome::PolicyOff
    );
    assert_eq!(
        scan_source(None, Some(1), None, &ChannelImportPolicy::default()),
        ChannelScanOutcome::NoSource
    );
    assert_eq!(
        scan_source(
            Some(missing),
            Some(1),
            None,
            &ChannelImportPolicy::default()
        ),
        ChannelScanOutcome::MonoSource
    );
    assert_eq!(
        scan_source(
            Some(missing),
            Some(2),
            None,
            &ChannelImportPolicy {
                mode: "alwaysMono".into(),
                ..Default::default()
            }
        ),
        ChannelScanOutcome::ForcedMono
    );
    assert_eq!(
        scan_source(
            Some(missing),
            Some(2),
            None,
            &ChannelImportPolicy::default()
        ),
        ChannelScanOutcome::Pending
    );
}

#[test]
fn scan_source_classifies_real_files() {
    let dir = std::env::temp_dir().join("hifishifter_channel_policy_scan");
    std::fs::create_dir_all(&dir).unwrap();
    let policy = ChannelImportPolicy::default();

    let fake = dir.join("scan_fake.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&fake, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();
    assert_eq!(
        scan_source(Some(&fake), Some(2), None, &policy),
        ChannelScanOutcome::FakeStereo
    );

    let real = dir.join("scan_true.wav");
    let mut w = hound::WavWriter::create(&real, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(-v).unwrap();
    }
    w.finalize().unwrap();
    assert_eq!(
        scan_source(Some(&real), Some(2), None, &policy),
        ChannelScanOutcome::TrueStereo
    );

    let _ = std::fs::remove_file(&fake);
    let _ = std::fs::remove_file(&real);
}

/// Writes a 2 s WAV; with `identical` L == R, else R = -L.
fn write_scan_wav(path: &std::path::Path, identical: bool) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..44_100 * 2 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(if identical { v } else { -v }).unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn slices_of_one_source_agree_whatever_the_batch() {
    // Slices of one source decided in the same batch must match per-item decisions: one
    // unreadable slice must not downgrade the rest.
    let dir = std::env::temp_dir().join("hifishifter_policy_batch");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fake.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..44_100 * 3 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();
    let policy = ChannelImportPolicy::default();

    let slice = |region: Option<(f64, f64)>| ScanRequest {
        source_path: Some(path.as_path()),
        source_channels: Some(2),
        region,
    };

    let solo = scan_sources_grouped(&[slice(Some((0.0, 1.0)))], &policy);
    // The second slice runs past the end of the file => unreadable, without affecting the first.
    let mixed = scan_sources_grouped(
        &[slice(Some((0.0, 1.0))), slice(Some((90.0, 120.0)))],
        &policy,
    );
    let pair = scan_sources_grouped(&[slice(Some((0.0, 1.0))), slice(Some((1.0, 2.0)))], &policy);
    assert_eq!(solo[0], ChannelScanOutcome::FakeStereo);
    assert_eq!(
        mixed[0], solo[0],
        "同批里有个读不到的切片时，其余切片结论不得改变"
    );
    assert_eq!(pair[0], solo[0]);
    assert_eq!(pair[1], solo[0], "同一源的两个切片结论必须一致");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn grouped_scan_matches_per_take_semantics() {
    // Several takes of one file with different regions: grouped decisions must equal
    // independent per-take decisions (only I/O is deduplicated).
    let dir = std::env::temp_dir().join("hifishifter_channel_policy_grouped");
    std::fs::create_dir_all(&dir).unwrap();
    let policy = ChannelImportPolicy::default();

    let mixed = dir.join("grouped_mixed.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&mixed, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    for i in 0..44_100 {
        let v = ((i as f32) * 0.02).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(-v).unwrap();
    }
    w.finalize().unwrap();

    let fake_part = dir.join("grouped_fake.wav");
    let true_part = dir.join("grouped_true.wav");
    write_scan_wav(&fake_part, true);
    write_scan_wav(&true_part, false);

    let requests = vec![
        // One fake-stereo file referenced by three takes: two equal regions + one different.
        ScanRequest {
            source_path: Some(fake_part.as_path()),
            source_channels: Some(2),
            region: Some((0.0, 0.5)),
        },
        ScanRequest {
            source_path: Some(fake_part.as_path()),
            source_channels: Some(2),
            region: Some((0.0, 0.5)),
        },
        ScanRequest {
            source_path: Some(fake_part.as_path()),
            source_channels: Some(2),
            region: Some((0.5, 1.5)),
        },
        // The same "fake then true" file: whole file is TrueStereo (conservative), the narrow
        // first segment is FakeStereo.
        ScanRequest {
            source_path: Some(mixed.as_path()),
            source_channels: Some(2),
            region: None,
        },
        ScanRequest {
            source_path: Some(mixed.as_path()),
            source_channels: Some(2),
            region: Some((0.0, 1.0)),
        },
        ScanRequest {
            source_path: Some(fake_part.as_path()),
            source_channels: Some(1),
            region: None,
        },
        ScanRequest {
            source_path: None,
            source_channels: Some(2),
            region: None,
        },
    ];
    let outcomes = scan_sources_grouped(&requests, &policy);
    assert_eq!(outcomes.len(), requests.len());
    assert_eq!(outcomes[0], ChannelScanOutcome::FakeStereo);
    assert_eq!(
        outcomes[1],
        ChannelScanOutcome::FakeStereo,
        "相同区间去重共享判定"
    );
    assert_eq!(outcomes[2], ChannelScanOutcome::FakeStereo);
    assert_eq!(
        outcomes[3],
        ChannelScanOutcome::TrueStereo,
        "整文件区间覆盖到后半真立体声段，不得判假"
    );
    assert_eq!(outcomes[4], ChannelScanOutcome::FakeStereo);
    assert_eq!(outcomes[5], ChannelScanOutcome::MonoSource);
    assert_eq!(
        outcomes[6],
        ChannelScanOutcome::NoSource,
        "无源 Take 不属于声道折叠的适用范围"
    );

    for (request, expected) in requests.iter().zip(&outcomes) {
        assert_eq!(
            scan_source(
                request.source_path,
                request.source_channels,
                request.region,
                &policy
            ),
            *expected,
            "分组判定必须与逐条判定一致"
        );
    }

    let _ = std::fs::remove_file(&mixed);
    let _ = std::fs::remove_file(&fake_part);
    let _ = std::fs::remove_file(&true_part);
}
