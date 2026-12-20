//! 工程文件策略与通道扫描的集成测试。
//!
//! 【为什么它们住在 app 而不是内核】这几条测试断言的是"打开工程时的通道扫描"——
//! 而扫描的实现 `commands::channel_scan` 属于 app 层（IPC 包装一侧）。
//! 它们原先写在 `project.rs` 的 `#[cfg(test)] mod tests` 里，`project.rs` 搬进内核后
//! 那层引用就断了。搬到 app 来是**顺理成章**的：测试跨的正是 app 与内核的边界，
//! 所以它本来就该住在能同时看见两边的那一侧。
//!
//! 其余不依赖扫描的工程文件测试（序列化、迁移、紧凑 JSON 等）留在内核的
//! `project.rs` 里 —— 它们只测内核自己的行为。

use crate::state::TimelineState;
use hifishifter_kernel::project::*;
use std::path::Path;

/// 写一个临时 WAV；`identical` 为 true 时 L == R（假立体声）。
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

/// 造一个"v4 形态"的工程：Take 存在但没有 channel_mode 字段。
fn timeline_with_legacy_take(source: &std::path::Path) -> TimelineState {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(root),
        Some("V".to_string()),
        Some(0.0),
        Some(1.0),
        Some(source.to_string_lossy().to_string()),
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

    // v4 的 Take **不再在打开时同步折叠**（那会让大工程冻结分钟级，且任何
    // 一次读不到都会因工程随即存成 v5 而永久漏判）。打开只负责把它标成
    // "从未判定"，折叠交给可恢复扫描。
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
    // 端到端：打开（不折叠）→ 可恢复扫描（折叠）。这是"漏判不再永久化"
    // 的主链路。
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
    // 折叠后档案权威 ⇒ 下一次打开不必再判（零解码）。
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
    // 用户在 v5 工程里显式把某 Take 设为 Normal(0)（= 明确不要折叠）：
    // 档案里记着"选了什么"，加载边界必须原样保留，扫描也不得碰它。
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
    // 回归：历史上加载边界把"没有档案"批量伪造成"用户决定"，而本程序写出的
    // 每个工程都是 v5 —— 于是保存过一次的工程里**所有** Take 都带着伪造封印，
    // 折叠功能（含右键"扫描假立体声并转换"）对所有工程彻底失效。
    // 这类档案没有 `chosen_mode`（没记用户选了什么），必须清回"未判定"。
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_channel_import_policy(
        &hifishifter_kernel::config::ChannelImportPolicy::default(),
    );
    let path = write_test_wav("v5_fabricated.wav", true);
    let mut tl = timeline_with_legacy_take(&path);
    // 伪造封印：标着 ORIGIN_USER，但没有任何"选了啥"的记录。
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

    // 清除之后，同一文件里的假立体声必须能被重新判定并折叠 —— 这就是
    // "右键菜单什么都没转换"的修复点。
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
    // 回归：v5 工程里"没有档案"就是"从未判定"，绝不是"用户决定"。
    // 曾经版本号 ≥ 5 被当作"用户已决定"，把整个功能锁死。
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
        clip.source_path,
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
