use super::*;

fn baseline(count: usize) -> RootBaseline {
    RootBaseline {
        frame_period_ms: 5.0,
        pitch_orig: vec![60.0; count],
        dyn_orig: vec![0.5; count],
        tension_orig: vec![0.0; count],
        pitch_key: Some("pitch".into()),
        dyn_key: Some("dyn".into()),
        ready: true,
        revision: 1,
        analysis_pending: false,

        ..Default::default()
    }
}

/// 剪贴板取窗口：只交出与窗口相交的那一段，边界样本不丢也不重采样。
#[test]
fn runs_in_window_hands_out_exactly_the_intersecting_slice() {
    let mut authority = ParamAuthority::default();
    // 显式钉住帧周期：本用例的窗口算术全部以 10 ms 为单位。
    authority.frame_period_ms = 10.0;
    // 20 帧 × 10 ms = 工程 [0.0, 0.2)。
    authority
        .write_range("root", "pitch", 0, &[61.0; 20], &[true; 20], 0.0)
        .unwrap();
    // 窗口 [0.05, 0.12) ⇒ 帧 5..=11，共 7 个样本。
    //
    // 【为什么终点那一格不算】帧 12 覆盖 [0.12, 0.13)，那是窗口**之外**的
    // 下一段素材。把端点当闭区间，复制一段 [a, b) 就会把 b 处那一格也带走，
    // 粘贴结果比源长一格 —— 用户看到的正是"复制之后末尾多出一帧"。
    let slice = authority.runs_in_window("root", "pitch", 0.05, 0.12);
    assert_eq!(slice.len(), 1);
    assert_eq!(slice[0].values.len(), 7, "窗口终点那一格属于下一段素材");
    assert!((slice[0].placement.start_sec - 0.05).abs() < 1e-9);
    assert_eq!(slice[0].values, vec![61.0; 7]);
    // 窗口完全在 run 之外 ⇒ 什么都不交。
    assert!(authority
        .runs_in_window("root", "pitch", 0.5, 0.6)
        .is_empty());
    // 反向 / 非有限窗口不 panic，也不交东西。
    assert!(authority
        .runs_in_window("root", "pitch", 0.6, 0.5)
        .is_empty());
    assert!(authority
        .runs_in_window("root", "pitch", f64::NAN, 0.5)
        .is_empty());
}

/// **一格一值**：run 覆盖 `[start, start + n·spf)`，最后一格里保持末值。
///
/// 【为什么这条必须存在】把覆盖区间当成"样本时刻"（`[start, start + (n−1)·spf]`）
/// 时，最后一格没有归属：一次拉伸把它放大成一整帧，那一帧就落回基线 —— 用户
/// 报的"边缘的帧变回原始值"。反方向也不能越界：终点之后的第一格属于下一段素材。
#[test]
fn a_run_owns_its_last_cell_and_nothing_after_it() {
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = 10.0;
    authority
        .write_range(
            "root",
            "pitch",
            0,
            &[61.0, 62.0, 63.0, 64.0],
            &[true; 4],
            0.0,
        )
        .unwrap();
    let run = &authority.roots["root"].runs["pitch_edit"][0];
    assert_eq!(run.value_at_project_sec(0.0), Some(61.0), "首格");
    assert_eq!(
        run.value_at_project_sec(0.035),
        Some(64.0),
        "末格里保持末值"
    );
    assert_eq!(
        run.value_at_project_sec(0.0399),
        Some(64.0),
        "末格的最后一瞬仍是末值"
    );
    assert_eq!(
        run.value_at_project_sec(0.04),
        None,
        "终点之后的第一格属于下一段素材"
    );
    // 视图长度必须容得下末格：4 格 × 10 ms ⇒ 至少 4 帧。
    let view = compose_root_view("root", &authority, &baseline(0), 0);
    assert!(
        view.params.pitch_edit.len() >= 4,
        "视图少了末格：{:?}",
        view.params.pitch_edit
    );
    assert_eq!(&view.params.pitch_edit[..4], &[61.0, 62.0, 63.0, 64.0]);
}

#[test]
fn empty_authority_displays_the_current_baseline() {
    let authority = ParamAuthority::default();
    let view = compose_root_view("root", &authority, &baseline(8), 0);
    // 0 = 未编辑；显示/渲染出口回退到 pitch_orig，不在编辑层复制基线。
    assert_eq!(view.params.pitch_edit, vec![0.0; 8]);
    assert_eq!(view.params.tension_edit, vec![0.0; 8]);
    assert_eq!(view.params.extra_curves["dyn"], vec![-1.0; 8]);
    assert!(!view.params.pitch_edit_user_modified);
}

#[test]
fn write_pitch_and_dyn_composes_mask_and_display() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range(
            "root",
            "pitch",
            2,
            &[64.0, 65.0, 66.0],
            &[true, true, true],
            0.0,
        )
        .unwrap();
    authority
        .write_range("root", "dyn", 4, &[0.25], &[true], -1.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &baseline(8), 3);
    assert_eq!(&view.params.pitch_edit[2..5], &[64.0, 65.0, 66.0]);
    assert_eq!(view.params.extra_curves["dyn"][4], 0.25);
    assert_eq!(
        view.edited_mask("pitch"),
        [false, false, true, true, true, false, false, false]
    );
    assert_eq!(
        view.edited_mask("dyn"),
        [false, false, false, false, true, false, false, false]
    );
    assert!(view.params.pitch_edit_user_modified);
    assert_eq!(view.authority_revision, authority.revision);
    assert_eq!(view.geometry_revision, 3);
}

#[test]
fn default_values_do_not_create_runs() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range(
            "root",
            "pitch",
            0,
            &[0.0, 5.0, 0.0],
            &[true, true, true],
            0.0,
        )
        .unwrap();
    assert_eq!(authority.root("root").unwrap().runs[PITCH_EDIT].len(), 1);
    authority.restore_range("root", "pitch", 0, 10);
    assert!(authority.roots.is_empty());
}

#[test]
fn later_seq_wins_on_overlap_and_replacement_removes_old_edits() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0, 62.0, 63.0], &[true; 3], 0.0)
        .unwrap();
    authority
        .write_range("root", "pitch", 1, &[70.0], &[true], 0.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &baseline(5), 0);
    assert_eq!(&view.params.pitch_edit[..3], &[61.0, 70.0, 63.0]);
    assert!(view.edited_mask("pitch")[0]);
}

#[test]
fn restore_returns_frames_to_baseline_and_preserves_surrounding_edits() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 6], &[true; 6], 0.0)
        .unwrap();
    authority.restore_range("root", "pitch", 2, 2);
    let view = compose_root_view("root", &authority, &baseline(8), 0);
    assert_eq!(
        &view.params.pitch_edit[..6],
        &[61.0, 61.0, 0.0, 0.0, 61.0, 61.0]
    );
    assert_eq!(
        view.edited_mask("pitch")[..6],
        [true, true, false, false, true, true]
    );
}

#[test]
fn empty_range_is_noop_and_oversize_is_rejected() {
    let mut authority = ParamAuthority::default();
    let revision = authority.revision;
    assert_eq!(
        authority
            .write_range("root", "pitch", 3, &[], &[], 0.0)
            .unwrap(),
        revision
    );
    let values = vec![61.0; MAX_RUN_VALUES + 1];
    let present = vec![true; MAX_RUN_VALUES + 1];
    assert!(authority
        .write_range("root", "pitch", 0, &values, &present, 0.0)
        .is_err());
    assert_eq!(authority.revision, revision);
}

#[test]
fn content_hash_is_stable_and_revision_is_monotonic() {
    let mut authority = ParamAuthority::default();
    let before = authority.content_hash();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    assert_ne!(before, authority.content_hash());
    let revision = authority.revision;
    authority.restore_range("none", "pitch", 0, 10);
    assert_eq!(authority.revision, revision, "no-op restore must not bump");
    authority.restore_range("root", "pitch", 0, 1);
    assert!(authority.revision > revision);
}

/// 【第三轮 K1】clip 之外（工程任意位置）的 run 必须能被擦掉。
///
/// 旧实现的夹取把"最后一个 clip 之后"变成不可擦区；用户报的"右键拖拽回弹"
/// 就是这条的直接后果。
#[test]
fn restore_outside_every_clip_erases_the_run() {
    let mut authority = ParamAuthority::default();
    // 帧 2000 = 10 s（fp=5ms），远超任何"clip 终点"。
    authority
        .write_range("root", "pitch", 2000, &[61.0; 10], &[true; 10], 0.0)
        .unwrap();
    assert!(authority.has_runs_in("root", "pitch", 2000, 10));
    let (revision, changed) = authority.restore_range("root", "pitch", 2000, 10);
    assert!(changed, "擦掉一条真实存在的 run 必须报告 changed");
    assert!(revision > 0);
    assert!(authority.roots.is_empty());
    assert!(!authority.has_runs_in("root", "pitch", 2000, 10));
}

/// 【第三轮 K2】区间越界到"工程尾之后"仍然是合法擦除域。
#[test]
fn restore_beyond_project_end_is_not_a_noop() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 500_000, &[70.0], &[true], 0.0)
        .unwrap();
    let (_, changed) = authority.restore_range("root", "pitch", 500_000, 1);
    assert!(changed);
    assert!(authority.is_pristine());
}

/// 【第三轮 K3】重复擦除是幂等的，第二次必须报 `changed == false`。
#[test]
fn restore_is_idempotent_and_reports_changed() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 4], &[true; 4], 0.0)
        .unwrap();
    let (first_rev, first) = authority.restore_range("root", "pitch", 0, 4);
    assert!(first);
    let (second_rev, second) = authority.restore_range("root", "pitch", 0, 4);
    assert!(!second, "第二次擦同一个区间不能再报告 changed");
    assert_eq!(first_rev, second_rev, "no-op 不得推进 revision");
}

/// 【第三轮 K4】整条轨一个 clip 都没有时，run 仍然要显示出来。
///
/// `baseline.frame_count() == 0` 是"这条轨没有任何分析结果"，不是"没有可显示的帧"。
#[test]
fn compose_keeps_runs_outside_clips_visible() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 100, &[55.0, 56.0, 57.0], &[true; 3], 0.0)
        .unwrap();
    let empty = RootBaseline {
        frame_period_ms: 5.0,
        ready: true,
        pitch_key: Some("k".into()),
        ..Default::default()
    };
    let view = compose_root_view("root", &authority, &empty, 0);
    assert!(view.params.pitch_edit.len() >= 103);
    assert_eq!(&view.params.pitch_edit[100..103], &[55.0, 56.0, 57.0]);
    assert_eq!(&view.edited_mask("pitch")[100..103], &[true, true, true]);
}

/// 【第三轮 K5】写一笔再擦同一笔，权威回到 pristine（不留空根、不留空 run）。
#[test]
fn write_then_restore_round_trip_leaves_no_runs() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 10, &[61.0, 62.0], &[true, true], 0.0)
        .unwrap();
    let (_, changed) = authority.restore_range("root", "pitch", 10, 2);
    assert!(changed);
    assert!(authority.is_pristine(), "空根必须被清掉");
    assert_eq!(authority.roots.len(), 0);
}

/// 【第三轮 K6】空区间 / 不存在的根一律 `false`，绝不误报。
#[test]
fn has_runs_in_is_false_for_an_empty_range() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    assert!(!authority.has_runs_in("root", "pitch", 0, 0));
    assert!(!authority.has_runs_in("missing", "pitch", 0, 10));
    assert!(!authority.has_runs_in("root", "tension", 0, 10));
    assert!(authority.has_runs_in("root", "pitch", 0, 1));
}

/// 【第三轮 K7】宿主分割：父段的重叠部分克隆给子段，并按新偏移重新放置。
#[test]
fn inherit_range_copies_the_overlap_and_offsets_it() {
    let mut authority = ParamAuthority::default();
    // 父段：帧 100..200 一条 61.0 的 run（0.5 s .. 1.0 s）。
    authority
        .write_range("root", "pitch", 100, &[61.0; 100], &[true; 100], 0.0)
        .unwrap();
    // 子段从父段的 150 帧处切出（0.75 s），搬到 0.25 s。
    let revision = authority.inherit_range("root", "pitch", 150, 50, 50, 50);
    assert!(revision > 0);
    let runs = &authority.root("root").unwrap().runs[PITCH_EDIT];
    assert_eq!(runs.len(), 2, "父段与子段各一条");
    // 子段落在帧 50..100，值逐帧相同。
    let child = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.25).abs() < 1e-9)
        .expect("子段必须落在 0.25 s");
    assert_eq!(child.values.len(), 50);
    assert!(child.values.iter().all(|value| *value == 61.0));
}

/// **轨道设置必须活着穿过显示合成**（第五轮 P1）。
///
/// 【回归对象】`RootBaseline::display()` 用 `..Default::default()` 重建
/// `TrackParamsState`，`extra_params` 因此每次合成后都是空表。提交闸
/// （`accept_workspace_edits_with_groups`）把合成结果整份写回编辑权威，
/// 于是用户打开的开关在下一次提交时被自己抹掉 —— 而
/// `gate_hifigan_effect_curves` 读不到 `breath_enabled` 就把气声 / 张力 /
/// 怒音三条曲线一起剥离，用户看到的是"这三个参数完全无效"。
#[test]
fn compose_root_view_preserves_static_track_params() {
    let mut base = baseline(8);
    base.extra_params.insert("breath_enabled".into(), 1.0);
    base.extra_params.insert("synth_mode".into(), 2.0);
    // 空权威：没有曲线覆写，视图**只有**基线能提供内容 —— 设置最容易被丢掉的一档。
    let view = compose_root_view("root", &ParamAuthority::default(), &base, 0);
    assert_eq!(
        view.params.extra_params.len(),
        2,
        "显示合成丢了轨道设置：{:?}",
        view.params.extra_params
    );
    assert_eq!(view.params.extra_params.get("breath_enabled"), Some(&1.0));
    assert_eq!(view.params.extra_params.get("synth_mode"), Some(&2.0));

    // 有曲线覆写时同样不许丢：曲线走权威，设置走基线，两条路互不覆盖。
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 4], &[true; 4], 0.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &base, 0);
    assert_eq!(view.params.extra_params.get("breath_enabled"), Some(&1.0));
    assert_eq!(&view.params.pitch_edit[..4], &[61.0; 4]);
}

/// 从**参数表**反推基线时也要带上设置（冷恢复第一帧走这条路）。
#[test]
fn a_baseline_built_from_params_keeps_the_track_settings() {
    let params = TrackParamsState {
        frame_period_ms: 5.0,
        extra_params: std::collections::HashMap::from([
            ("breath_enabled".to_string(), 1.0),
            ("hifigan_tension".to_string(), 1.0),
        ]),
        ..Default::default()
    };
    let base = RootBaseline::from_params(&params);
    assert_eq!(base.extra_params.len(), 2);
    let view = compose_root_view("root", &ParamAuthority::default(), &base, 0);
    assert_eq!(view.params.extra_params, params.extra_params);
}

#[test]
fn a_bad_run_is_quarantined_alone() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    authority.root_mut("root").runs.insert(
        "pitch_edit".into(),
        vec![PlacedRun::new(
            9,
            9,
            vec![0.0],
            RunPlacement {
                start_sec: 0.0,
                seconds_per_frame: 0.005,
            },
        )],
    );
    let report = authority.sanitize();
    assert_eq!(report.dropped_runs, 1);
    assert!(authority.roots.is_empty());
}
/// **不变量：扫描窗口只由 run 自己决定，与工程长度无关。**
///
/// 这条用例钉住的是"合成成本不再随工程长度增长"这件事的形状：一条 100 s 处的
/// 10 格 run，在一百万帧的工程里只应扫到它自己那 10 格（加一格余量）。区间算宽
/// 只是白扫，算窄就会少画一段编辑线 —— 两种都不会报错，只会在现场表现为
/// "某一段的编辑值变回原始值"。
#[test]
fn the_run_scan_window_is_bounded_by_the_run() {
    let run = PlacedRun::new(
        1,
        1,
        vec![1.0; 10],
        RunPlacement {
            start_sec: 100.0,
            seconds_per_frame: 0.01,
        },
    );
    let window = run_frame_window(&run, 10.0, 1_000_000);
    assert_eq!(window.start, 10_000);
    assert_eq!(window.end, 10_011, "10 格 + 1 格余量");
}

/// **不变量：窗口化扫描不改变任何一个数值。**
///
/// 参考实现是旧写法（每个 run 逐帧全扫）。两者必须逐帧相同 —— 包括起点不在格上
/// 的 run、与帧周期不一致的采样间隔（要求插值）、以及同一参数上的多条 run。
#[test]
fn the_windowed_run_scan_matches_a_full_scan() {
    let frames = 400usize;
    let fp = 10.0f64; // 100 帧 / 秒
    let baseline = RootBaseline {
        frame_period_ms: fp,
        pitch_orig: vec![100.0; frames],
        ready: true,
        ..Default::default()
    };
    let runs = vec![
        // 起点 0.55 s 不在格上（格点是 0.56 s），覆盖到 0.85 s。
        PlacedRun::new(
            1,
            1,
            vec![120.0; 30],
            RunPlacement {
                start_sec: 0.55,
                seconds_per_frame: 0.01,
            },
        ),
        // 紧接其后的一段，验证"上一条刚结束、下一条立刻开始"。
        PlacedRun::new(
            2,
            2,
            vec![80.0; 60],
            RunPlacement {
                start_sec: 2.0,
                seconds_per_frame: 0.01,
            },
        ),
        // 采样间隔 5 ms（比帧网格细一倍）：必须走插值。
        PlacedRun::new(
            3,
            3,
            vec![90.0, 110.0, 130.0],
            RunPlacement {
                start_sec: 3.0,
                seconds_per_frame: 0.005,
            },
        ),
    ];
    let mut root = RootParamAuthority::default();
    root.runs.insert(PITCH_EDIT.to_owned(), runs.clone());
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = fp;
    authority.roots.insert("root".to_owned(), root);

    let view = compose_root_view("root", &authority, &baseline, 0);

    // 参考实现：旧写法（每个 run 从 0 扫到 count）。
    let mut expected = vec![0.0f32; frames];
    let mut mask = vec![false; frames];
    let mut ordered = runs.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|run| (run.seq, run.id));
    for run in ordered {
        for frame in 0..frames {
            let sec = frame as f64 * fp / 1000.0;
            let Some(value) = run.value_at_project_sec(sec) else {
                continue;
            };
            if !is_edited_value(PITCH_EDIT, value, default_value_for_key(PITCH_EDIT)) {
                continue;
            }
            expected[frame] = value;
            mask[frame] = true;
        }
    }
    assert_eq!(view.params.pitch_edit, expected);
    assert_eq!(view.edited.get(PITCH_EDIT), Some(&mask));
}
