use super::*;

/// 把读数还原成与日志同一形状的一行（`<class> <body>`）。
///
/// 【为什么测试不直接比对 `ClickReport`】现场读的是**日志行**：类名与主体拼起来
/// 才是读者看到的东西。断言那一行，等于断言"读者能不能读懂"。
fn lines(ledger: &ClickLedger) -> Vec<String> {
    ledger
        .drain_reports()
        .into_iter()
        .map(|report| format!("{} {}", report.class.as_str(), report.body))
        .collect()
}

fn sample(max_step: f32) -> BlockSample {
    BlockSample {
        stream: 0,
        kind: 3,
        seam: SeamCode::None,
        fade_len: 0,
        frames: 512,
        first: 0.0,
        last: 0.0,
        max_step,
        peak: max_step,
        input_peak: f32::NAN,
        uncovered: 0,
        rms: max_step.max(0.01),
        edge: false,
        first_of_stream: false,
        pos: NO_POSITION,
        pos_sec: f32::NAN,
    }
}

/// **"有声 → 整块零 → 有声"必须报成 `hole`，而不是悄无声息。**
///
/// 【为什么要单独钉这一条】块内阶跃判据对整块零的 `max_step` 恰好是 0，包络判据
/// 在 `rms <= 1e-5` 时直接放弃 —— 于是"真正的静音断点"是账本里唯一看不见的一类，
/// 而它正是用户反复报的那个症状。
#[test]
fn a_block_that_collapses_to_silence_is_reported_as_a_hole() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(BlockSample {
            peak: 0.4,
            rms: 0.2,
            ..sample(0.01)
        });
    }
    ledger.record(BlockSample {
        peak: 0.0,
        rms: 0.0,
        first: 0.0,
        last: 0.0,
        ..sample(0.0)
    });
    let lines = lines(&ledger);
    assert_eq!(lines.len(), 1, "只应有那一条：{lines:?}");
    assert!(lines[0].starts_with("hole "), "{}", lines[0]);
    assert!(lines[0].contains("peak=0.0000"), "{}", lines[0]);
}

/// 绝对阈值：一次满幅跳变必须被判成可疑，且带得出它的全部读数。
#[test]
fn a_full_scale_step_is_reported_with_its_readings() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    // 【为什么这里不带 `seam`】带上的话它会被归成 `switch` 类（那一类无条件
    // 打印），本条要钉的是 `step` 判据本身。
    ledger.record(BlockSample {
        uncovered: 96,
        edge: false,
        input_peak: 0.0,
        ..sample(0.8)
    });
    let lines = lines(&ledger);
    assert_eq!(lines.len(), 1, "只应有那一条：{lines:?}");
    let line = &lines[0];
    // 每一行都以**事件类**开头：`step` / `envelope` / `switch`。没有这个前缀，
    // 一条日志无法回答"这一下是阶跃、包络还是换源"，而那正是排查的第一步。
    assert!(line.starts_with("step "), "{line}");
    assert!(line.contains("max_step=0.8000"), "{line}");
    assert!(line.contains("uncovered=96"), "{line}");
    assert!(line.contains("edge=false"), "{line}");
    assert!(line.contains("input_peak=0.0000"), "{line}");
    // 位置与接续必须在每一行里：没有它们，`block=` 只是一个序号，无法换算成
    // 时间，也就无法回答"这一下在工程第几秒"。
    assert!(line.contains(" at="), "{line}");
    assert!(line.contains(" jump="), "{line}");
}

/// **位置与接续**：连续块的 `jump` 必须为 0，断开时必须报出差值。
///
/// 【为什么这条要钉】`max_step` / `envelope` 都是**跨块**比较：两块不相接时它们
/// 量的根本不是同一段音频的接缝，报出来的每个数都无意义。"这条账本能不能按顺序
/// 读"本身必须先是一个可断言的事实。
#[test]
fn a_position_gap_is_reported_and_a_contiguous_run_is_not() {
    let ledger = ClickLedger::new();
    for index in 0..4 {
        ledger.record(BlockSample {
            pos: 48_000 + index * 512,
            ..sample(0.001)
        });
    }
    let blocks = ledger.recorded();
    assert!(
        blocks.iter().all(|block| block.jump == 0),
        "严格相接的块不该报跳变：{blocks:?}"
    );
    // 跳到别处：差值必须立刻可见（正数 = 向前，负数 = 回卷）。
    ledger.record(BlockSample {
        pos: 96_000,
        ..sample(0.001)
    });
    let last = ledger
        .recorded()
        .into_iter()
        .max_by_key(|block| block.seq)
        .unwrap();
    assert_eq!(last.jump, 96_000 - (48_000 + 4 * 512));
    assert!(
        last.sample.pos_sec.is_nan(),
        "夹具没有给秒，读数必须诚实地说不知道"
    );
}

/// **源切换无条件报告**：它是"用户听到那一下"的位置，不能被"可疑"过滤器挡在门外。
///
/// 【为什么这条必须单独钉住】旧账本只有"阶跃显著"一类判据。而一次 20 ms 等功率
/// 过渡逐样本连续（`max_step` 只有 0.01 量级）—— 一条都不报。于是用户的"咔"在
/// 读数上完全隐形，每一轮修复都只能靠"再听一遍"来判定。
#[test]
fn a_source_switch_is_always_reported() {
    let ledger = ClickLedger::new();
    for _ in 0..8 {
        ledger.record(sample(0.001));
    }
    // 一个平滑、但**换了源**的块：阶跃很小，包络也正常。
    ledger.record(BlockSample {
        seam: SeamCode::WideCrossfade,
        ..sample(0.002)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1, "换源必须报一次");
    assert_eq!(reports[0].class, ClickClass::Switch);
    assert!(reports[0].body.contains("seam=wide"), "{}", reports[0].body);
}

/// **包络类事件**：20 ms 等功率过渡掉 3 dB 就是这一类。
///
/// 【为什么阶跃判据看不见它】等功率混合的两侧信号是连续的，`max_step` 只有
/// 0.01 量级；但能量在中点掉一半，听感就是一次"抿"。只有 RMS 比值能抓住它。
#[test]
fn an_envelope_dip_is_reported_even_without_a_step() {
    let ledger = ClickLedger::new();
    for _ in 0..6 {
        ledger.record(BlockSample {
            rms: 0.2,
            ..sample(0.001)
        });
    }
    ledger.record(BlockSample {
        rms: 0.05,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1, "包络塌陷必须报一次");
    assert_eq!(reports[0].class, ClickClass::Envelope);
}

/// 同一块只报告一次（UI 定时器 20 ms 一次，环里会存活 2.7 s）。
#[test]
fn a_block_is_reported_once() {
    let ledger = ClickLedger::new();
    ledger.record(sample(0.9));
    assert_eq!(lines(&ledger).len(), 1);
    assert!(lines(&ledger).is_empty(), "同一块不得重复打印");
    ledger.record(sample(0.9));
    assert_eq!(lines(&ledger).len(), 1, "新块仍要打印");
    assert_eq!(ledger.suspicious(), 2);
}

/// 平滑内容不得触发。
#[test]
fn smooth_content_never_trips_the_ledger() {
    let ledger = ClickLedger::new();
    for index in 0..200 {
        let step = 0.002 + (index % 7) as f32 * 0.0005;
        ledger.record(sample(step));
    }
    assert!(lines(&ledger).is_empty());
}

/// 相对阈值：安静段落里的小阶跃也要报（绝对阈值够不着它）。
#[test]
fn a_small_step_in_a_quiet_passage_is_still_relative_suspicious() {
    assert!(is_suspicious(0.06, 0.002));
    assert!(!is_suspicious(0.003, 0.002));
}

/// 整段静音（中位数为 0）时只看绝对阈值 —— 否则任何非零都会被判成"相对过大"。
#[test]
fn silence_uses_the_absolute_threshold_only() {
    assert!(!is_suspicious(0.01, 0.0));
    assert!(is_suspicious(0.3, 0.0));
}

/// **只有"这一块里有不属于我们的帧"才升级为 WARN。**
///
/// 【为什么这条必须钉住】账本量的是输出波形，它分不开"音乐换了口气"与"我们换错
/// 了源"。唯一分得开的事实是覆盖：`uncovered > 0` 与 `edge`。现场 30 秒的渲染
/// 有 200 多条 `envelope` / `step` 读数，它们全是正常音乐动态 —— 一旦这些也进
/// WARN，真正的故障就没人看得见了。
#[test]
fn only_a_block_that_claims_frames_it_did_not_read_is_blamed() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    // 完全覆盖、只是内容在动：读数，不是故障。
    ledger.record(BlockSample {
        rms: 0.05,
        ..sample(0.001)
    });
    // 同样的形状，但这一块里有 96 帧不是我们写的：证据。
    // （`rms` 再抬一档，让它在包络判据上同样成立 —— 本条问的是归因，
    //   不是判据，两块都必须先被产出。）
    ledger.record(BlockSample {
        rms: 0.5,
        uncovered: 96,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 2, "两条都要产出");
    assert!(
        !reports[0].blamed,
        "覆盖完整的包络起伏只是读数：{:?}",
        reports[0].class
    );
    assert!(
        reports[1].blamed,
        "有未覆盖帧的块必须能归因于我们：{:?}",
        reports[1].class
    );
}

/// 覆盖边落在块内同样是一份证据（宿主原声与处理结果在块内翻转）。
#[test]
fn a_coverage_edge_inside_the_block_is_blamed() {
    let ledger = ClickLedger::new();
    for _ in 0..4 {
        ledger.record(sample(0.001));
    }
    ledger.record(BlockSample {
        rms: 0.05,
        edge: true,
        ..sample(0.001)
    });
    let reports = ledger.drain_reports();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].blamed, "{:?}", reports[0].class);
}

/// 类名与下标必须一一对应：汇总行按 `ClickClass::index` 分桶，错一位就会把
/// "洞"记成"阶跃"。
#[test]
fn every_class_has_its_own_bucket_and_name() {
    let classes = [
        ClickClass::Switch,
        ClickClass::Hole,
        ClickClass::Step,
        ClickClass::Envelope,
    ];
    assert_eq!(classes.len(), ClickClass::COUNT);
    for (expected, class) in classes.iter().enumerate() {
        assert_eq!(class.index(), expected, "{}", class.as_str());
    }
    let names: Vec<&str> = classes.iter().map(|class| class.as_str()).collect();
    assert_eq!(names, vec!["switch", "hole", "step", "envelope"]);
}

/// 环满之后仍按序号升序返回，且不会重复。
#[test]
fn the_ring_wraps_without_reordering() {
    let ledger = ClickLedger::new();
    for _ in 0..(CLICK_RING + 10) {
        ledger.record(sample(0.001));
    }
    let blocks = ledger.recorded();
    assert_eq!(blocks.len(), CLICK_RING);
    assert!(blocks.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert_eq!(ledger.blocks(), (CLICK_RING + 10) as u64);
}
