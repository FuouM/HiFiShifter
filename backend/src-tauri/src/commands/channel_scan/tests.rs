use super::*;
use crate::state::ClipTake;
use hifishifter_kernel::channel_decision::ChannelDecisionRecord;
use hifishifter_kernel::config::ChannelImportPolicy;

/// 写一个临时 WAV；`identical` 为 true 时 L == R（假立体声）。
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

/// 造一个单 Clip 单 Take 的时间线，Take 指向 `source`。
fn timeline_with_take(source: Option<&std::path::Path>) -> crate::state::TimelineState {
    let mut tl = crate::state::TimelineState::default();
    let track = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track),
        Some("V".to_string()),
        Some(0.0),
        Some(1.0),
        source.map(|p| p.to_string_lossy().to_string()),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).expect("clip");
    clip.sync_take_from_flat();
    for take in &mut clip.takes {
        take.channel_mode = 0;
        take.channel_decision = None;
    }
    tl
}

/// 走一遍"收集 → 判定 → 写回"，返回写回统计。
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
    // 回归（"有声但扫不到"）：渲染/引擎一律读 `Clip.source_path`，而扫描过去
    // 只读 Take 自己的字段。两者一旦不同步（旧版序列化、归档快照、派生路径），
    // 就会出现最坏的不一致 —— 用户听得到声音，扫描却认为这个 Take 没有音频源，
    // 于是"扫描假立体声并转换"静默地什么都不做，状态栏永远 0 个 Take。
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/x.wav")));
    // Take 侧的路径缺位，而 Clip 投影（= 渲染路径读的那份）仍在。
    tl.clips[0].takes[0].source_path = None;
    assert_eq!(
        tl.clips[0].source_path.as_deref(),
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
    // 反方向同样重要：inactive Take 不能退回投影 —— 投影是 active Take 的
    // 路径，借用它会把两个完全不同的素材混为一谈（对错误的文件下折叠结论）。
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
    // `takes` 为空时，投影本身就是那个唯一的 Take（与 `sync_take_from_flat`
    // 的物化规则一致）。不能当作"没有音频"：渲染路径照样用它出声。
    let policy = ChannelImportPolicy::default();
    let path = write_wav("projected_only.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
        tl.clips[0].takes.clear();
        tl.clips[0].active_take_id = None;
        assert!(tl.clips[0].source_path.is_some(), "投影里仍有音频源");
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
        assert_eq!(tl.clips[0].channel_mode, 2, "投影也要同步");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_blank_source_path_counts_as_having_no_source() {
    // 空白路径不是"不可读"，而是"没有源"：过去它通过了 `is_none()` 检查，
    // 会被判成 Pending 反复重试，报告里也读不出真正的原因。
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/z.wav")));
    tl.clips[0].takes[0].source_path = Some("   ".into());
    tl.clips[0].source_path = None;
    let selection = collect_targets(&tl, None, &policy, true, true);
    assert!(selection.targets.is_empty());
    assert_eq!(selection.eligibility.skipped_no_source, 1);
}

#[test]
fn eligibility_explains_a_zero_candidate_result() {
    // "0 个 Take" 必须可解释：选区对不上 / 没有音频源 / 用户封印，三者在
    // 界面上曾经长得一模一样。
    let policy = ChannelImportPolicy::default();
    let mut tl = timeline_with_take(Some(std::path::Path::new("C:/audio/a.wav")));
    let track = tl.tracks[0].id.clone();
    tl.add_clip(Some(track), Some("M".into()), Some(2.0), Some(1.0), None);
    let track = tl.tracks[0].id.clone();
    let id = tl.add_clip(
        Some(track),
        Some("S".into()),
        Some(4.0),
        Some(1.0),
        Some("C:/audio/s.wav".into()),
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

    // 选区与后端对不上时，matched_clips 为 0 —— 另一种完全不同的原因。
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
    // 用户此刻点的是"扫描假立体声并转换"—— 那是一条更新的、更具体的指令，
    // 不该被一条旧的声道模式设置挡掉（否则命令会一声不吭地什么都不做）。
    // 而自动扫描（打开工程时的补漏）绝不该悄悄推翻用户的选择。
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

    // 而且折叠真的落地（一条撤销步可回退）。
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
    // 手动重扫（include_settled）也照样跳过。
    assert!(collect_targets(&tl, None, &policy, true, true)
        .targets
        .is_empty());
}

#[test]
fn the_explicit_scan_detects_even_when_the_import_policy_is_off() {
    // 回归：显式命令（右键"扫描假立体声并转换"）曾直接套用导入策略的 mode，
    // 于是"不自动转换声道"会把命令静默变成空操作 —— 用户点了却没有反应。
    let path = write_wav("explicit_off.wav", true, 1);
    let tl = timeline_with_take(Some(&path));
    let stored = ChannelImportPolicy {
        mode: "off".into(),
        ..Default::default()
    };

    // 自动路径：off 就是不判定（符合"不自动转换"的语义）。
    let auto = plan(
        collect_targets(&tl, None, &stored, false, true).targets,
        &stored,
        false,
    );
    assert!(
        auto.iter().all(|p| p.resolution.mode.is_none()),
        "off 时自动扫描不得折叠"
    );

    // 显式命令：强制检测语义 ⇒ 假立体声必须被识别并折叠。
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
    // 回归：导入策略设为"全部转换为单声道"时，显式扫描曾跟着无差别折叠 ——
    // 一个叫"扫描假立体声"的命令不该有折叠真立体声的破坏力。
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
    // 这是"漏判不再永久化"的核心：第一次读不到 ⇒ 记 pending ⇒ 下一轮
    // 仍在候选里。旧实现会把这种 Take 永久留在 channel_mode = 0。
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

    // 第二轮：仍然进候选（对比"已定论"的真立体声会被跳过）。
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
    // 已定论且上下文未变 ⇒ 零解码直接采用（跨会话复用）。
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
    // 工程切换后，在途扫描不得把结论写进新工程的同 id Take。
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
    // 判定只对消费区间负责：区间变了必须重判（否则 trim 出来的新片段
    // 会沿用旧区间得出的结论）。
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
        tl.clips[0].source_start_sec = 0.25;
        tl.clips[0].source_end_sec = 0.75;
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
    // 手动扫描是用户显式操作，必须可撤销；后台迁移则不留撤销步。这里覆盖
    // 撤销步路径本身（它要在**持有 timeline 锁**时快照，写错就是自我死锁）。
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
        // 手动重扫连"已定论"的 Take 也一并重判。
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
    // 撤销点是惰性的：判定说"该折叠"但 Take 已是目标模式时，写回是 no-op，
    // 不该因此多出一个空的撤销步（用户按撤销会发现"什么都没变"）。
    let policy = ChannelImportPolicy::default();
    let path = write_wav("noop_undo.wav", true, 1);
    let state = AppState::default();
    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = timeline_with_take(Some(&path));
        crate::state::TimelineState::populate_clip_file_metadata(&mut tl.clips[0]);
        // 已经是目标模式 + 档案已定论。
        tl.clips[0].takes[0].channel_mode = 2;
        tl.clips[0].channel_mode = 2;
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
    // 再加一个 Clip。
    let track = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track),
        Some("W".to_string()),
        Some(2.0),
        Some(1.0),
        Some("C:/y.wav".to_string()),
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
