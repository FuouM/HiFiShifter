use super::*;

/// 与 `model.rs` 的测试同形的辅助：取某个 clip 的 `start_sec`。
///
/// 【为什么两边各持一份】测试辅助函数不跨模块共享 —— 让 `model.rs` 保持自包含，
/// 它才能整体搬进内核 crate 而不拖着 app 层的测试工具。
fn find_clip_start(timeline: &TimelineState, clip_id: &str) -> f64 {
    timeline
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .map(|clip| clip.start_sec)
        .unwrap_or(f64::NAN)
}
/// 记事本必须能被撤销/重做恢复，且**与记事本无关的撤销不得清空它**。
///
/// 回归对象 1：早期实现里记事本只存在前端、后端只在保存时看到它，于是
/// 「记事本有内容时，为任意操作执行撤销都会清空记事本」。
///
/// 回归对象 2：合并曾靠前端 700ms 停手超时，长编辑会话（停顿 > 阈值）
/// 会产生大量「编辑记事本」记录，既撤不回编辑前状态、还会把其它操作的
/// 历史挤出撤销栈上限。现在合并在后端按**历史结构**进行：前沿一步就是
/// 「编辑记事本」时，后续写入无限并入 —— 只有其它操作介入或跳转离开
/// 才落定。时间完全不参与。
#[test]
fn notes_edit_is_recorded_in_history_and_kept_across_other_undos() {
    let state = AppState::default();
    assert_eq!(state.current_notes_value(), "");

    // 一段连续输入：任意多次调用（间隔长短无关——合并不看时间）只产生
    // **一个**撤销步。停顿用例刻意不引入 sleep：结构化合并在逻辑上就
    // 不可能因停顿分裂，sleep 只会拖慢测试。
    for (index, next) in ["H", "He", "Hel", "Hello, wor", "Hello, world!"]
        .iter()
        .enumerate()
    {
        state.set_notes_markdown(next.to_string());
        let (undo_depth, _) = state.history_depths();
        assert_eq!(undo_depth, 1, "第 {index} 次写入后仍必须只有一步");
    }
    assert_eq!(state.current_notes_value(), "Hello, world!");

    // 再来一个**非记事本**操作：移动 clip。它必须正常落定记事本步、
    // 另起新步 —— 这是"合并被其它操作打断"的断言。
    {
        let mut tl = state.timeline.lock().unwrap();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(Some(track_id), None, Some(0.0), Some(1.0), None);
        drop(tl);
        let prev_sec = find_clip_start(&state.timeline.lock().unwrap(), &clip_id);
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
        tl.clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap()
            .start_sec = prev_sec + 5.0;
    }
    let (undo_depth, _) = state.history_depths();
    assert_eq!(undo_depth, 2, "其它操作必须另起一步");

    // 其它操作介入后，记事本输入再开**新的一步**（前一步已落定）。
    state.set_notes_markdown("Hello, world! -- second session".to_string());
    let (undo_depth, _) = state.history_depths();
    assert_eq!(undo_depth, 3);

    // 撤销第二次记事本会话：回到第一会话结束时的内容。
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some("Hello, world!".to_string()));
    assert_eq!(state.current_notes_value(), "Hello, world!");

    // 撤销 clip 移动：记事本原样保留（回归对象 1 的核心断言）。
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        state.current_notes_value(),
        "Hello, world!",
        "无关操作的撤销清空了记事本 —— 回归"
    );

    // 再撤销一步 = 跨过第一段记事本编辑：恢复到编辑**开始之前**的内容。
    // 整段长会话（5 次写入）只占这一步 —— 撤销一次即回到编辑前状态。
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some(String::new()));
    assert_eq!(state.current_notes_value(), "");

    // 重做：记事本回到编辑后的内容。
    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.notes_markdown, Some("Hello, world!".to_string()));
    assert_eq!(state.current_notes_value(), "Hello, world!");
}

/// 撤销回到“空编辑集”时也必须抬高 revision，否则前端单调闸会把回包丢掉。
#[test]
fn undo_and_redo_bump_revision_across_empty_edit_sets() {
    let state = AppState::default();
    let root = {
        let mut timeline = state.timeline.lock().unwrap();
        timeline.add_track(None, None, None);
        timeline.tracks[0].id.clone()
    };
    // 第 1 步：空编辑集。
    {
        let timeline = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&timeline, HistoryOp::ParamCurve);
    }
    // 第 2 步：非空编辑集，revision = 7。
    {
        let mut timeline = state.timeline.lock().unwrap();
        let params = timeline
            .params_by_root_track
            .entry(root.clone())
            .or_default();
        params.param_block_edits.revision = 7;
        params.param_block_edits.blocks = vec![hifishifter_kernel::param_blocks::UserParamBlock {
            id: "root".into(),
            geometry: hifishifter_kernel::param_blocks::BlockGeometry::Root {
                span: hifishifter_kernel::param_blocks::RootSpan {
                    start_sec: 0.0,
                    end_sec: 1.0,
                },
            },
            deleted: false,
            manual: true,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }];
        state.checkpoint_timeline(&timeline, HistoryOp::ParamCurve);
    }
    let undo = state.undo_timeline();
    assert!(undo.ok);
    let undo_revision = {
        let timeline = state.timeline.lock().unwrap();
        timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.revision)
            .unwrap_or(0)
    };
    assert!(
        undo_revision > 7,
        "撤销到空编辑集也必须抬高 revision：{undo_revision}"
    );
    let redo = state.redo_timeline();
    assert!(redo.ok);
    let redo_revision = {
        let timeline = state.timeline.lock().unwrap();
        timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.revision)
            .unwrap_or(0)
    };
    assert!(
        redo_revision > undo_revision,
        "重做必须继续抬高 revision：{redo_revision} <= {undo_revision}"
    );
}

/// 「边缘拉伸」的选区快照：随**产生它的那一步**记录，撤销/重做/跳转由载荷带回；
/// 位置被复用（新检查点丢弃重做分支）时必须清空，不得继承旧分支的快照。
///
/// 这是"撤销后曲线回来了、选区却没回到拉伸前"的根治点：前端不再按撤销深度
/// 推断"我这一步是第几步"，因此不存在镜像滞后 / 分支裁剪导致的位置错位。
#[test]
fn param_selection_step_rides_on_its_history_step() {
    let state = AppState::default();
    let before: Vec<[f32; 2]> = vec![[1.0, 2.0]];
    let after: Vec<[f32; 2]> = vec![[1.0, 3.0]];

    // 第 1 步：参数曲线（拉伸回写的首块打点），随后登记该步的选区变化。
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::ParamCurve);
    }
    assert_eq!(
        state.record_param_selection_step(before.clone(), after.clone())["ok"],
        serde_json::json!(true),
        "当前步是参数曲线步时应登记成功",
    );

    // 撤销这一步：载荷带回拉伸**前**的选区。
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(before.clone()));

    // 跳回该步所在状态（「操作记录」双击）：带回拉伸**后**的选区。
    let payload = state.set_history_position(1, HistoryJumpIntent::Jump);
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(after.clone()));

    // 再撤销一次（重做栈因此非空）—— 下一步要验证"位置被复用"。
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(payload.param_selection_restore, Some(before.clone()));

    // 位置被复用：此时做一次**别的**检查点（丢弃重做分支、复用第 1 个位置），
    // 新步不得继承旧分支的选区快照。
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        payload.param_selection_restore, None,
        "被复用的位置必须清空旧分支的选区快照",
    );

    // 与选区无关的步骤不得触碰选区（载荷不带该字段）。
    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(
        payload.param_selection_restore, None,
        "非拉伸步重做时不得改动选区",
    );

    // 登记接口只接受参数曲线步：当前位置是 MoveClip 时应拒绝。
    assert_eq!(
        state.record_param_selection_step(before, after)["ok"],
        serde_json::json!(false),
    );
}

/// 登记接口把选区归一为**整数帧**：非有限项丢弃、帧号取整、帧数下钳 0。
///
/// 前端本来就发整数（选区内部单位即帧），这里再归一一次是为了把"整数帧"
/// 这条不变式钉在**写入侧** —— 不依赖调用方自律，也让磁盘上的历史文件
/// 永远是规整的整数。
#[test]
fn record_param_selection_step_normalizes_to_integer_frames() {
    let state = AppState::default();
    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::ParamCurve);
    }
    assert_eq!(
        state.record_param_selection_step(
            // 非有限项被丢弃；10.4 → 10、20.6 → 21。
            vec![[10.4, 20.6], [f32::NAN, 3.0], [f32::INFINITY, 3.0]],
            // 起点可以为负（选区被拖到 0 左侧时随数据越界），帧数不夹到负。
            vec![[-5.0, -7.2]],
        )["ok"],
        serde_json::json!(true),
    );

    let h = state.timeline_history.lock().unwrap();
    let step = h
        .records
        .iter()
        .find_map(|record| record.param_selection.as_ref())
        .expect("选区注记已登记");
    assert_eq!(step.before, vec![[10.0, 21.0]], "取整并丢弃非有限项");
    assert_eq!(step.after, vec![[-5.0, 0.0]], "帧数下钳 0，起点不夹");
}

/// 【自动交叉淡化并入几何步】WP-3 的核心回归。
///
/// 修前：auto 写回是几何提交之后的第二条 `checkpoint:false` 命令，它「属于
/// 第 2 步」的唯一凭据是下一次打点拍下的 snapshot —— 只要那一步先拍到了
/// 旧 auto 值，撤销就会退回「第 1 步的淡入长度」。
/// 修后：auto 与几何在同一次提交（同一个 checkpoint）里落盘。
///
/// 复演：初始态（auto=0.1）→ checkpoint → 改几何 + auto（0.2）→
/// checkpoint → 改手动 fade → undo ⇒ auto == 0.2（第 2 步），不是 0.1。
#[test]
fn auto_fade_rides_on_the_same_history_step_as_geometry() {
    let state = AppState::default();
    let clip_id = {
        let mut tl = state.timeline.lock().unwrap();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(Some(track_id), None, Some(0.0), Some(1.0), None);
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.auto_fade_in_sec = 0.1;
        clip.fade_in_sec = 0.05;
        clip_id
    };
    let read = |state: &AppState| -> (f64, f64, f64) {
        let tl = state.timeline.lock().unwrap();
        let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
        (clip.start_sec, clip.auto_fade_in_sec, clip.fade_in_sec)
    };
    assert_eq!(read(&state), (0.0, 0.1, 0.05));

    // 第 2 步：checkpoint 后改几何，并把 auto 目标值并进同一次提交。
    {
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.start_sec = 2.0;
        clip.auto_fade_in_sec = 0.2;
    }

    // 第 3 步：checkpoint 后改手动 fade。
    {
        let mut tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::EditClip);
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.fade_in_sec = 0.4;
    }

    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(
        read(&state),
        (2.0, 0.2, 0.05),
        "撤销淡变必须回到含 auto 的几何步（auto == 第 2 步的值，不是第 1 步）"
    );

    let payload = state.undo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (0.0, 0.1, 0.05), "再撤销回到第 1 步");

    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (2.0, 0.2, 0.05));

    let payload = state.redo_timeline();
    assert!(payload.ok);
    assert_eq!(read(&state), (2.0, 0.2, 0.4));
}

/// 【硬约束的判据】`checkpoint:false` 只有存在「尚未封口的步」时才能并入；
/// 没有的话它就会静默改掉时间线而没人能撤（`set_clips_state_bulk` 据此拒绝）。
#[test]
fn history_step_is_open_tracks_the_unclosed_step() {
    let state = AppState::default();
    assert!(
        !state.history_step_is_open(),
        "没有任何打点 → 没有可并入的步"
    );

    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    assert!(
        state.history_step_is_open(),
        "打点后当前位置就是尚未封口的步"
    );

    state.undo_timeline();
    assert!(!state.history_step_is_open(), "撤销落在已封口的快照上");

    state.redo_timeline();
    assert!(!state.history_step_is_open(), "重做同理（记录已封口）");

    {
        let tl = state.timeline.lock().unwrap();
        state.checkpoint_timeline(&tl, HistoryOp::MoveClip);
    }
    assert!(state.history_step_is_open(), "新的打点重新开一步");
}
