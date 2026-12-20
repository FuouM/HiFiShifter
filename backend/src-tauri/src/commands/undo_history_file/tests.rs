use super::{find_undo_file, undo_file_path_for};
use hifishifter_kernel::sync::MutexExt;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_undo_file_test_{}_{}",
        std::process::id(),
        tag
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn project_switch_controls_undo_persistence_not_the_global_default() {
    use crate::state::{AppState, HistoryOp};

    let state = AppState::default();
    {
        let tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, HistoryOp::AddClip);
    }

    // 工程级开关默认关闭（= 全局「新建工程默认值」的新默认）：不写出。
    assert!(
        super::serialize_undo_history(&state).is_none(),
        "默认应不写出 UNDO 数据"
    );

    // 打开工程级开关 → 有历史就有内容可写。
    state.set_project_save_undo_history(true);
    assert!(
        super::serialize_undo_history(&state).is_some(),
        "工程级开关开启后应能序列化 UNDO 数据"
    );

    // 关闭工程级开关 → 不再写出 UNDO 数据。
    state.set_project_save_undo_history(false);
    assert!(
        super::serialize_undo_history(&state).is_none(),
        "工程级开关关闭后不应写出 UNDO 数据"
    );

    // 全局默认只决定新工程的初值，不影响当前工程。
    let mut settings = hifishifter_kernel::config::UiSettings::default();
    settings.save_undo_history_by_default = true;
    state.store_ui_settings_cache(&settings);
    assert!(
        super::serialize_undo_history(&state).is_none(),
        "全局默认不应覆盖当前工程的开关"
    );

    // 重新打开工程级开关 → 恢复写出。
    state.set_project_save_undo_history(true);
    assert!(super::serialize_undo_history(&state).is_some());
}

/// 同一进程的自动保存与手动保存可能并发：临时名必须逐次唯一。
#[test]
fn concurrent_saves_use_distinct_temp_paths() {
    use crate::state::{AppState, HistoryOp};

    let dir = temp_dir("concurrent_temp_names");
    let project = dir.join("project.hshp");
    let state = AppState::default();
    {
        let tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, HistoryOp::AddClip);
    }
    state.set_project_save_undo_history(true);

    std::thread::scope(|scope| {
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let project = &project;
                let state = &state;
                scope.spawn(move || super::save_undo_history(state, project))
            })
            .collect();
        for writer in writers {
            assert!(writer.join().expect("save thread"));
        }
    });
    assert!(super::undo_file_path_for(&project).unwrap().is_file());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().contains(".hfs-undo-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic replace must not leave temp files"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn undo_file_name_keeps_extension_and_uppercases_suffix() {
    let project = PathBuf::from("/tmp/projects/1.hshp");
    assert_eq!(
        undo_file_path_for(&project),
        Some(PathBuf::from("/tmp/projects/1.hshp-UNDO"))
    );
}

#[test]
fn lookup_is_case_insensitive_for_the_undo_suffix() {
    for variant in ["-UNDO", "-undo", "-Undo", "-uNdO"] {
        let dir = temp_dir(variant);
        let project = dir.join("1.hshp");
        std::fs::write(&project, b"{}").expect("write project");
        let companion = dir.join(format!("1.hshp{variant}"));
        std::fs::write(&companion, b"{}").expect("write companion");
        // 大小写不敏感的文件系统（Windows）上，命中的路径名可能与写入时
        // 的大小写不同：只断言“找得到且确实存在”。
        let found = find_undo_file(&project)
            .unwrap_or_else(|| panic!("variant {variant} should be found in {}", dir.display()));
        assert!(
            found.is_file(),
            "variant {variant}: {found:?} is not a file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn missing_companion_file_is_not_found() {
    let dir = temp_dir("missing");
    let project = dir.join("2.hshp");
    std::fs::write(&project, b"{}").expect("write project");
    // 同目录下另一个工程的伴生文件不应被误匹配。
    std::fs::write(dir.join("other.hshp-UNDO"), b"{}").expect("write other");
    assert_eq!(find_undo_file(&project), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exact_uppercase_name_wins() {
    let dir = temp_dir("prefer");
    let project = dir.join("3.hshp");
    std::fs::write(&project, b"{}").expect("write project");
    std::fs::write(dir.join("3.hshp-UNDO"), b"{}").expect("write upper");
    std::fs::write(dir.join("3.hshp-undo"), b"{}").expect("write lower");
    assert_eq!(
        find_undo_file(&project),
        Some(dir.join("3.hshp-UNDO")),
        "标准大写名优先"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 选区注记（帧制）必须随伴生文件往返：重新打开工程后撤销那一步仍能恢复选区。
#[test]
fn param_selection_survives_the_undo_file_round_trip() {
    use crate::state::{AppState, HistoryOp};

    let dir = temp_dir("selection_round_trip");
    let project = dir.join("4.hshp");
    std::fs::write(&project, b"{}").expect("write project");

    // 一步参数曲线编辑，并把该步的选区快照登记上去（帧制）。
    let state = AppState::default();
    {
        let tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, HistoryOp::ParamCurve);
    }
    let before: Vec<[f32; 2]> = vec![[100.0, 200.0]];
    let after: Vec<[f32; 2]> = vec![[100.0, 400.0]];
    assert_eq!(
        state.record_param_selection_step(before.clone(), after.clone())["ok"],
        serde_json::json!(true),
    );

    state.set_project_save_undo_history(true);
    let bytes = super::serialize_undo_history(&state).expect("serialize undo history");
    std::fs::write(dir.join("4.hshp-UNDO"), &bytes).expect("write companion");

    // 全新状态读回：注记原样回来，且**不做任何单位换算**（写进去是帧，读出来还是帧）。
    let restored = AppState::default();
    assert!(
        super::load_undo_history(
            &restored,
            &project,
            hifishifter_kernel::project::CURRENT_PROJECT_FILE_VERSION
        ),
        "应能从伴生文件恢复历史"
    );
    {
        let h = restored.timeline_history.lock_or_recover();
        let step = h
            .records
            .iter()
            .find_map(|record| record.param_selection.as_ref())
            .expect("选区注记应随文件往返");
        assert_eq!(step.before, before, "拉伸前的选区应原样恢复");
        assert_eq!(step.after, after, "拉伸后的选区应原样恢复");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// v1 文件（选区注记存的是**拍**）读入时：历史照常恢复，只丢弃那一个注记。
///
/// 【为什么不是整份拒绝】撤销历史是用户资产（"能撤多远"），不该因为一个附属
/// 注记换了单位而全部作废；而拍制注记与帧制注记在数值上无法区分，也没有
/// BPM 可供换算，因此只能丢弃。
#[test]
fn v1_files_keep_the_history_but_drop_the_beat_selection_annotation() {
    use crate::state::AppState;

    let dir = temp_dir("v1_downgrade");
    let project = dir.join("5.hshp");
    std::fs::write(&project, b"{}").expect("write project");

    // 手写一份 v1 文件：一条记录，带拍制选区注记，无状态快照。
    let v1 = serde_json::json!({
        "version": 1,
        "saved_at_ms": 1,
        "started_at_ms": 1,
        "position": 0,
        "records": [{
            "label": "param_curve",
            "at_ms": 1,
            "param_selection": { "before": [[1.0, 2.0]], "after": [[1.0, 3.0]] },
        }],
    });
    std::fs::write(
        dir.join("5.hshp-UNDO"),
        serde_json::to_vec(&v1).expect("serialize v1"),
    )
    .expect("write companion");

    let restored = AppState::default();
    assert!(
        super::load_undo_history(
            &restored,
            &project,
            hifishifter_kernel::project::CURRENT_PROJECT_FILE_VERSION
        ),
        "v1 文件仍应被接受（否则用户整份撤销历史作废）"
    );
    {
        let h = restored.timeline_history.lock_or_recover();
        assert_eq!(h.records.len(), 1, "记录本身保留");
        assert_eq!(
            h.records[0].label.as_deref(),
            Some("param_curve"),
            "记录的标签保留"
        );
        assert!(
            h.records[0].param_selection.is_none(),
            "拍制选区注记必须丢弃（单位已变，无法换算）"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未来版本（高于当前）仍然拒绝：那是新程序写出的、本程序读不懂的形态。
#[test]
fn future_versions_are_rejected() {
    use crate::state::AppState;

    let dir = temp_dir("future_version");
    let project = dir.join("6.hshp");
    std::fs::write(&project, b"{}").expect("write project");
    let future = serde_json::json!({
        "version": super::UNDO_FILE_VERSION + 1,
        "position": 0,
        "records": [{ "label": "param_curve", "at_ms": 1 }],
    });
    std::fs::write(
        dir.join("6.hshp-UNDO"),
        serde_json::to_vec(&future).expect("serialize"),
    )
    .expect("write companion");

    let restored = AppState::default();
    assert!(
        !super::load_undo_history(
            &restored,
            &project,
            hifishifter_kernel::project::CURRENT_PROJECT_FILE_VERSION
        ),
        "更高版本的文件不得被当成当前格式读入"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
