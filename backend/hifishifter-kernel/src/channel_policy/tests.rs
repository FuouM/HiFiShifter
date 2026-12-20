use super::*;
use crate::config::ChannelImportPolicy;

/// 测试便捷：走一遍生产的"锁外判定 → 锁内应用"两步。
///
/// 返回声道模式是否真的变了（与生产语义一致：只有模式变化才算"折叠"）。
fn resolve(take: &mut ClipTake, policy: &ChannelImportPolicy) -> bool {
    let resolution = precompute_take_decision(take, policy);
    apply_resolution(take, resolution).mode_changed
}

/// 同上，但返回完整落点（用于断言判定档案）。
fn resolve_full(take: &mut ClipTake, policy: &ChannelImportPolicy) -> AppliedResolution {
    let resolution = precompute_take_decision(take, policy);
    apply_resolution(take, resolution)
}

/// 造一个空白 Take（走 add_clip 的正式构造路径，避免手写字面量漂移）。
fn blank_take() -> ClipTake {
    let mut tl = crate::state::TimelineState::default();
    let track = tl.tracks.first().map(|t| t.id.clone());
    let id = tl.add_clip(track, Some("t".into()), Some(0.0), Some(1.0), None);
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

/// 仓库里现成的真实素材（与 `stereo_detect` 的测试共用同一份 fixture）。
fn demo_mp3_path() -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    path.is_file().then_some(path)
}

#[test]
fn interactive_decisions_are_signed_with_the_short_container_budget() {
    // 本次修复的核心：导入 / 粘贴 / 换源这些**用户正在等待**的路径必须默认
    // 套用短容器预算。以前它们隐式继承长预算，于是"看第 N 秒要解到第 N 秒"
    // 直接变成数秒的等待。
    //
    // 判定档案的签名含预算，所以这里用"档案签名"来断言实际生效的预算：
    // 若交互式路径误用长预算，签名就等于后台扫描的签名，短预算结论会被当成
    // 权威而顶掉后台重判。这条同时钉住"两者必须可区分"。
    let policy = ChannelImportPolicy::default();
    let short_sig = policy
        .detect_options()
        .with_container_budget_sec(crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC)
        .signature();
    let long_sig = policy.detect_options().signature();
    assert_ne!(short_sig, long_sig, "短预算与长预算必须产出不同签名");

    // 源文件缺失时判定为 Pending，但仍会留下档案 —— 正好用来读签名。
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
    // 分组只是 I/O 组织（同一路径少解一次），不是另一套判定语义：落点与档案
    // 必须与逐条判定**逐字段一致**。批量新建 / 批量导入都改走分组路径了，
    // 一旦两边漂移，同一素材会因为"和谁一起被处理"而得到不同声道模式。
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
    // 同一素材被多个模板引用是批量新建的常态。去重只能省解码，不能让某个
    // 引用拿到与其它引用不同的落点 —— 那正是"同一文件有的折叠有的没折叠"
    // 的历史 bug 形状。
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
    // 源路径不存在：alwaysMono 不需要解码，仍必须折叠。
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
    // Unknown（文件不可读）→ 不动，避免把无法判定的素材误折叠。
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    let policy = ChannelImportPolicy::default();
    assert!(!resolve(&mut take, &policy));
    assert_eq!(take.channel_mode, 0);
}

#[test]
fn no_source_path_is_left_alone() {
    // 无音频源的 Take（MIDI / 空白 Clip）不属于声道折叠的适用范围：
    // 连 alwaysMono 也不碰它，也不留下判定档案（否则它会在扫描报告里
    // 冒充"读不到"而反复重试）。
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
    // 文件不存在 ⇒ Pending（不是"单声道"）：档案必须记成待重试，
    // 否则这个 Take 的漏判会被永久静默。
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
    // 关键回归：探测不出声道数（文件不可读）曾被当成"单声道源"静默跳过，
    // 于是假立体声素材永不解码、永不重试，报告里还显示成"无事可做"。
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
    // 策略关闭时不该留下"我们看过了"的痕迹：否则用户重新打开功能后，
    // 这些 Take 会被当成"已定论"而跳过。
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
    // 用户显式设置过的 Take：自动扫描必须永远放手。
    let mut take = take_with(Some("C:/definitely/missing.wav"), Some(2));
    take.channel_decision = Some(ChannelDecisionRecord::user(0));
    take.channel_mode = 0;
    let policy = ChannelImportPolicy {
        mode: "alwaysMono".into(),
        ..Default::default()
    };
    // `precompute_take_decision` 本身不做候选筛选（那是 collect_targets 的
    // 职责），所以这里直接断言候选筛选的判据。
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
    // 构造一个 L == R 的临时 WAV，走完整判定链路。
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
    // 已经是目标模式、且档案已落 → 第二次不再报告任何改变。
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
    // 越界目标模式经 from_raw 回落 Normal(0)；绝不能让非法值写进 Take。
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
    // "已定论但无需动作"（真立体声）：只记账，不改模式。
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
    let id = tl.add_clip(track, Some("t".into()), Some(0.0), Some(1.0), None);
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
    // 只有双声道源的那条被折叠。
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

    // 只有"假立体声"与"强制转换"会改模式。
    assert_eq!(
        ChannelScanOutcome::FakeStereo.resolution(&smart, ctx).mode,
        Some(2)
    );
    assert_eq!(
        ChannelScanOutcome::ForcedMono.resolution(&forced, ctx).mode,
        Some(4),
        "目标模式取自策略"
    );
    // 其余结论一律不改模式，但**仍然要记账**（这样"读不到"才有重试机会）。
    for keep in [
        ChannelScanOutcome::MonoSource,
        ChannelScanOutcome::TrueStereo,
        ChannelScanOutcome::Pending,
    ] {
        let resolution = keep.resolution(&smart, ctx);
        assert_eq!(resolution.mode, None, "{keep:?}");
        assert!(resolution.record.is_some(), "{keep:?} 必须落下档案");
    }
    // 不适用 / 策略关闭：既不改模式，也不留档案。
    for noop in [ChannelScanOutcome::PolicyOff, ChannelScanOutcome::NoSource] {
        let resolution = noop.resolution(&smart, ctx);
        assert_eq!(resolution.mode, None, "{noop:?}");
        assert!(resolution.record.is_none(), "{noop:?} 不该留下痕迹");
    }
    // 即便判定结果是"假立体声"，策略关闭时也不得折叠、不留档案。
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
    // 原因字符串是 IPC 契约的一部分。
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
    // 策略关闭：不做判定。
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
    // 无源（MIDI / 空白 Clip）：不适用，且**不是**"读不到"。
    assert_eq!(
        scan_source(None, Some(1), None, &ChannelImportPolicy::default()),
        ChannelScanOutcome::NoSource
    );
    // 单声道源：无需判定。
    assert_eq!(
        scan_source(
            Some(missing),
            Some(1),
            None,
            &ChannelImportPolicy::default()
        ),
        ChannelScanOutcome::MonoSource
    );
    // 强制转换：不判定内容。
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
    // 智能模式但源不可读 → Pending（不折叠，且下次重试）。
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

/// 写 2 秒 WAV；`identical` 时 L == R，否则 R = −L。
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
    // 用户可见性质：同一源文件的多个切片被放在**同一批**判定时，结论必须与
    // 逐条判定时一致 —— 不能因为同批里有个读不到的切片就把其余的都降级。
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
    // 第二个切片越出文件末尾 ⇒ 读不到，但它不该影响第一个切片。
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
    // 同一文件的多个 Take 以不同消费区间引用 —— 分组判定的结论必须与
    // 逐 Take 独立判定逐条一致（区间语义不变，去重的只是 I/O）。
    let dir = std::env::temp_dir().join("hifishifter_channel_policy_grouped");
    std::fs::create_dir_all(&dir).unwrap();
    let policy = ChannelImportPolicy::default();

    // 前 1 秒假立体声、后 1 秒真立体声的拼接文件。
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
        // 同一假立体声文件被三个 Take 引用：两个相同区间 + 一个不同区间。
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
        // 同一"前假后真"文件：整文件判 TrueStereo（保守），窄前段判 FakeStereo。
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
        // 快路径：单声道源 / 策略强制 / 缺源。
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

    // 与逐条 scan_source 逐条对拍（同样输入、独立实现路径）。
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
