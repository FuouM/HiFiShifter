//! Integration tests for project-file policy and the channel scan.
//!
//! They live in the app (not the kernel) because they assert the channel scan on project open,
//! implemented by `commands::channel_scan` (app layer) and crossing the app/kernel boundary.
//! Project-file tests that do not need the scan stay in the kernel's `project.rs`.

use crate::state::TimelineState;
use hifishifter_kernel::project::*;
use std::path::Path;

/// Writes a temporary WAV; with `identical` true, L == R (fake stereo).
fn write_test_wav(name: &str, identical: bool) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("hifishifter_project_policy_test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).expect("wav");
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).expect("l");
        w.write_sample(if identical { v } else { -v }).expect("r");
    }
    w.finalize().expect("finalize");
    path
}

/// Builds a "v4-shaped" project: a Take exists but has no channel_mode field.
fn timeline_with_legacy_take(source: &std::path::Path) -> TimelineState {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(root),
        Some("V".to_string()),
        Some(0.0),
        Some(1.0),
        Some(source.to_string_lossy().to_string()),
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).expect("clip");
    clip.sync_take_from_flat();
    for take in &mut clip.takes {
        take.channel_mode = 0;
        take.source_channels = None;
    }
    tl
}

#[test]
fn legacy_project_takes_stay_eligible_for_the_resumable_scan() {
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("legacy_fake.wav", true);
    let tl = timeline_with_legacy_take(&path);

    let (finalized, _missing) = finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 4);

    // A v4 Take is **not folded synchronously on open** (that freezes big projects for minutes,
    // and any failed read would be missed permanently once the project is saved as v5). Open only
    // marks it "never judged"; folding is left to the recoverable scan.
    assert_eq!(
        finalized.clips[0].takes[0].channel_mode, 0,
        "打开阶段不得改写模式"
    );
    assert_eq!(
        finalized.clips[0].takes[0].channel_decision, None,
        "v4 的 Take 必须保持'从未判定'，否则不会被扫描纳入候选"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn legacy_take_is_actually_folded_by_the_resumable_scan() {
    // End to end: open (no folding), then recoverable scan (folding): the main path of
    // "a missed judgement is no longer permanent".
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("legacy_fold_e2e.wav", true);
    let tl = timeline_with_legacy_take(&path);

    let (mut finalized, _missing) =
        finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 4);

    let policy = hifishifter_kernel::config::channel_import_policy();
    let targets =
        crate::commands::channel_scan::collect_targets(&finalized, None, &policy, false, true);
    assert_eq!(targets.targets.len(), 1, "v4 的 Take 必须在扫描候选里");
    let planned = crate::commands::channel_scan::plan(targets.targets, &policy, false);
    assert_eq!(
        planned[0].outcome,
        hifishifter_kernel::channel_policy::ChannelScanOutcome::FakeStereo
    );
    let resolution = planned[0].resolution;
    let applied = hifishifter_kernel::channel_policy::apply_resolution(
        &mut finalized.clips[0].takes[0],
        resolution,
    );
    assert!(applied.mode_changed, "假立体声应被折叠");
    assert_eq!(finalized.clips[0].takes[0].channel_mode, 2);
    // After folding the record is authoritative, so the next open need not judge again.
    let ctx = hifishifter_kernel::channel_policy::DecisionContext::for_take(
        &finalized.clips[0].takes[0],
        &policy.detect_options(),
    );
    assert!(
        finalized.clips[0].takes[0]
            .channel_decision
            .expect("record")
            .is_authoritative_for(
                finalized.clips[0].takes[0].source_file_fingerprint,
                ctx.policy_sig,
                ctx.region_q
            ),
        "折叠结论必须落成权威档案，否则每次打开都会重判"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn legacy_project_keeps_true_stereo_takes() {
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("legacy_true.wav", false);
    let tl = timeline_with_legacy_take(&path);

    let (finalized, _missing) = finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 4);

    assert_eq!(
        finalized.clips[0].takes[0].channel_mode, 0,
        "真立体声不得被折叠"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_trusted_user_seal_survives_the_load_boundary() {
    // The user explicitly set a Take to Normal(0) (= no folding) in a v5 project: the record keeps
    // the choice, the load boundary must preserve it, and the scan must not touch it.
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("v5_explicit.wav", true);
    let mut tl = timeline_with_legacy_take(&path);
    tl.clips[0].takes[0].channel_decision =
        Some(hifishifter_kernel::channel_decision::ChannelDecisionRecord::user(0));

    let (finalized, _missing) = finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 5);

    assert_eq!(
        finalized.clips[0].takes[0].channel_mode, 0,
        "用户显式选择的模式不得被改写"
    );
    let record = finalized.clips[0].takes[0]
        .channel_decision
        .expect("可信的用户封印必须保留");
    assert!(record.is_trusted_user_seal());
    assert_eq!(record.chosen_mode, Some(0), "封印必须记得用户选了什么");
    let policy = hifishifter_kernel::config::channel_import_policy();
    assert!(
        crate::commands::channel_scan::collect_targets(&finalized, None, &policy, false, true)
            .targets
            .is_empty(),
        "用户真实选择过的 Take 不得进入自动扫描候选"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_fabricated_user_seal_is_cleared_so_the_scan_can_fold_again() {
    // Regression: the load boundary used to forge "no record" into "user decided", and every
    // project this program writes is v5, so after one save **all** Takes carried a forged seal
    // and folding (incl. the context-menu "scan fake stereo and convert") was dead everywhere.
    // Such records have no `chosen_mode` and must be reset to "undecided".
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("v5_fabricated.wav", true);
    let mut tl = timeline_with_legacy_take(&path);
    // Forged seal: marked ORIGIN_USER but with no record of what was chosen.
    tl.clips[0].takes[0].channel_decision = Some(
        hifishifter_kernel::channel_decision::ChannelDecisionRecord {
            origin: hifishifter_kernel::channel_decision::ORIGIN_USER,
            verdict: hifishifter_kernel::channel_decision::VERDICT_USER,
            chosen_mode: None,
            fingerprint: None,
            policy_sig: 0,
            region_q: None,
        },
    );

    let (mut finalized, _missing) =
        finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 5);

    assert_eq!(
        finalized.clips[0].takes[0].channel_decision, None,
        "伪造的用户封印必须被清除（否则该 Take 永久免疫于折叠）"
    );

    // After clearing, fake stereo in the same file must be judged and folded again (the fix for
    // "the context menu converted nothing").
    let policy = hifishifter_kernel::config::channel_import_policy();
    let targets =
        crate::commands::channel_scan::collect_targets(&finalized, None, &policy, true, true);
    assert_eq!(targets.targets.len(), 1, "清掉伪造封印后 Take 必须重回候选");
    let planned = crate::commands::channel_scan::plan(targets.targets, &policy, false);
    assert_eq!(
        planned[0].outcome,
        hifishifter_kernel::channel_policy::ChannelScanOutcome::FakeStereo
    );
    let applied = hifishifter_kernel::channel_policy::apply_resolution(
        &mut finalized.clips[0].takes[0],
        planned[0].resolution,
    );
    assert!(applied.mode_changed, "假立体声必须被折叠");
    assert_eq!(finalized.clips[0].takes[0].channel_mode, 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_v5_take_with_no_record_stays_eligible_for_the_scan() {
    // Regression: in a v5 project "no record" means "never judged", never "user decided"
    // (version >= 5 used to be read as "user decided", which locked the whole feature).
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("v5_undecided.wav", true);
    let tl = timeline_with_legacy_take(&path);

    let (finalized, _missing) = finalize_timeline_for_session(tl, Path::new("C:/proj/t.hshp"), 5);

    assert_eq!(
        finalized.clips[0].takes[0].channel_decision, None,
        "v5 工程的空档案必须保持'未判定'，不得被伪造为'用户决定'"
    );
    let policy = hifishifter_kernel::config::channel_import_policy();
    assert_eq!(
        crate::commands::channel_scan::collect_targets(&finalized, None, &policy, false, true)
            .targets
            .len(),
        1,
        "未判定的 Take 必须在自动扫描候选里"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn probe_v4_flat_project_targets() {
    let dir = std::env::temp_dir().join("hifishifter_probe_v4");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("probe.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&wav, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32) * 0.01).sin() * 0.4;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();
    let src = wav.to_string_lossy().replace('\\', "/");

    let value = serde_json::json!({
        "version": 4,
        "name": "legacy",
        "timeline": {
            "tracks": [{
                "id": "track_1", "name": "Track", "order": 0,
                "muted": false, "solo": false, "volume": 1.0,
                "compose_enabled": false,
                "pitch_analysis_algo": "nsf_hifigan_onnx",
                "color": "#4a8fd1"
            }],
            "clips": [{
                "id": "clip_1", "track_id": "track_1", "name": "Legacy Clip",
                "start_sec": 0.0, "length_sec": 1.0, "color": "blue",
                "source_path": src,
                "duration_sec": 1.0, "duration_frames": 44100,
                "source_sample_rate": 44100,
                "gain": 1.0, "muted": false,
                "source_start_sec": 0.0, "source_end_sec": 1.0,
                "playback_rate": 1.0, "reversed": false,
                "channel_mode": 0,
                "fade_in_sec": 0.0, "fade_out_sec": 0.0,
                "fade_in_curve": "sine", "fade_out_curve": "sine"
            }],
            "bpm": 120.0, "playhead_sec": 0.0, "project_sec": 1.0,
            "next_track_order": 1
        }
    });
    let bytes = serde_json::to_vec(&value).unwrap();
    let loaded = match hifishifter_kernel::project::load_project_file(&bytes) {
        Ok(v) => v,
        Err(e) => {
            println!("PARSE ERR: {e}");
            return;
        }
    };
    let (fin, _m) = hifishifter_kernel::project::finalize_timeline_for_session(
        loaded.timeline,
        std::path::Path::new(&wav),
        4,
    );
    let clip = &fin.clips[0];
    println!(
        "V4FLAT: takes={} clip.src={:?} take0.src={:?} take0.region={:?}",
        clip.takes.len(),
        clip.source_path(),
        clip.takes.first().and_then(|t| t.source_path.clone()),
        clip.takes
            .first()
            .map(|t| (t.source_start_sec, t.source_end_sec))
    );
    let policy = hifishifter_kernel::config::channel_import_policy().for_explicit_scan();
    let filter: std::collections::HashSet<String> = [clip.id.clone()].into_iter().collect();
    println!(
        "V4FLAT TARGETS(filtered)={} TARGETS(all)={}",
        crate::commands::channel_scan::collect_targets(&fin, Some(&filter), &policy, true, true)
            .targets
            .len(),
        crate::commands::channel_scan::collect_targets(&fin, None, &policy, true, true)
            .targets
            .len()
    );
    let _ = std::fs::remove_file(&wav);
}
