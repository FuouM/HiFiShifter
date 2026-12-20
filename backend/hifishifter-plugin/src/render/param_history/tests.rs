use super::*;

fn snapshot(tag: u64) -> Arc<EditState> {
    let mut state = EditState::default();
    state.revision = tag;
    Arc::new(state)
}

fn cursor(entry: i32) -> CursorReading {
    CursorReading {
        entry,
        num_entries: 1000,
        // anchor 取一个与索引无关的值，模拟每次手势写下的新 token。
        anchor: Some(entry as u64 * 7 + 1),
    }
}

/// 游标序列必须翻译成正确的应用序列，而且每个目标只应用一次。
#[test]
fn the_cursor_sequence_applies_each_target_once() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    let _ = journal.record(cursor(2), snapshot(2), "param_curve");
    let _ = journal.record(cursor(3), snapshot(3), "param_curve");
    let _ = journal.record(cursor(4), snapshot(4), "param_curve");
    // 撤销两笔：4 → 2。
    journal.observe(cursor(3));
    let (first, unresolved) = journal.take_pending();
    let first = first.expect("游标 3 必须解析到第 3 条");
    assert!(!unresolved);
    assert_eq!(first.target, Some(2), "entry 3 对应第二笔手势（gesture 2）");
    assert_eq!(first.snapshot.revision, 3);
    journal.note_applied(&first);
    // 同一位置再看一次：不重复应用。
    journal.observe(cursor(3));
    assert!(journal.take_pending().0.is_none());
    // 再撤一笔，到我们第一笔之前 ⇒ 基线。
    journal.observe(cursor(1));
    let (second, _) = journal.take_pending();
    let second = second.expect("游标 1 必须解析到基线");
    assert_eq!(second.target, None);
    assert_eq!(second.snapshot.revision, 0, "基线是编辑之前的那一份");
    journal.note_applied(&second);
    // 重做回到 4：目标又变了，必须应用。
    journal.observe(cursor(4));
    let (third, _) = journal.take_pending();
    assert_eq!(third.expect("重做必须应用").target, Some(3));
}

/// 超出容量之后仍然能撤销最近 100 步，而且不会错乱。
#[test]
fn an_overflowing_journal_still_undoes_the_last_hundred_steps() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    for entry in 1..=(PARAM_HISTORY_CAPACITY as i32 + 8) {
        let _ = journal.record(cursor(entry), snapshot(entry as u64), "param_curve");
    }
    assert_eq!(journal.len(), PARAM_HISTORY_CAPACITY);
    // 最旧保留的那一条是 9（1..=108 里丢掉前 8 条）。
    let oldest = 9;
    journal.observe(cursor(oldest));
    let (apply, unresolved) = journal.take_pending();
    let apply = apply.expect("最旧保留的一条必须还能撤销");
    assert!(!unresolved);
    assert_eq!(apply.target, Some(oldest as u64));
    assert_eq!(apply.snapshot.revision, oldest as u64);
    // 再往前一步 ⇒ 基线（= 被丢掉那一条的快照），而不是"没有答案"。
    journal.observe(cursor(oldest - 1));
    let (apply, unresolved) = journal.take_pending();
    let apply = apply.expect("溢出之后基线仍然必须给出答案");
    assert!(!unresolved);
    assert_eq!(apply.target, None);
    assert_eq!(
        apply.snapshot.revision,
        (oldest - 1) as u64,
        "基线必须是「最旧保留记录之前」的那一份"
    );
}

/// 索引相同、状态标识不同 ⇒ 那一条已经被顶掉了，不得被"复活"。
#[test]
fn a_replaced_entry_is_dropped_instead_of_resurrected() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    let _ = journal.record(cursor(2), snapshot(2), "param_curve");
    let replaced = CursorReading {
        entry: 2,
        num_entries: 1000,
        anchor: Some(999),
    };
    journal.observe(replaced);
    let (apply, unresolved) = journal.take_pending();
    assert!(!unresolved, "还有基线可回，不算超出范围");
    let apply = apply.expect("必须回落到基线");
    assert_eq!(apply.target, None);
    assert_eq!(apply.snapshot.revision, 0);
}

/// 同索引被顶掉时，它之后的 redo 分支也必须一起截断。
#[test]
fn a_replaced_entry_drops_the_redo_branch_after_it() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    for entry in 2..=4 {
        let _ = history.record(cursor(entry), snapshot(entry as u64), "param_curve");
    }
    assert_eq!(history.len(), 3);
    history.observe(CursorReading {
        entry: 3,
        num_entries: 1000,
        anchor: Some(999),
    });
    let (apply, unresolved) = history.take_pending();
    assert!(!unresolved);
    let apply = apply.expect("entry 3 was replaced, so we must fail closed to the baseline");
    assert_eq!(apply.target, None);
    assert_eq!(apply.snapshot.revision, 0);
    history.note_applied(&apply);
    assert_eq!(
        history.len(),
        1,
        "the old redo branch (entries 3 and 4) is gone"
    );
    // 旧分支的 entry 4 不得复活：游标回到 4 时目标仍是 entry 2。
    history.observe(cursor(4));
    let (apply, _) = history.take_pending();
    assert!(
        apply.is_none(),
        "entry 4 was part of the truncated branch and must not be applied again"
    );
}

/// 一份从未记录过的日志不得产生任何应用，也不得报"超出范围"。
#[test]
fn a_journal_without_records_never_reports_an_apply() {
    let mut journal = ParamHistory::default();
    for entry in [0, 1, 2, 5] {
        journal.observe(cursor(entry));
        let (apply, unresolved) = journal.take_pending();
        assert!(apply.is_none());
        assert!(!unresolved, "打开工程时不得报「超出可撤销范围」");
    }
    assert_eq!(journal.unresolved(), 0);
}

/// 应用失败时目标必须留着（下一拍重试），不能静默丢弃。
#[test]
fn a_failed_apply_is_retried_on_the_next_tick() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    let _ = journal.record(cursor(1), snapshot(1), "param_curve");
    journal.observe(cursor(0));
    let (apply, _) = journal.take_pending();
    let apply = apply.expect("游标 0 必须解析到基线");
    journal.requeue(&apply);
    assert!(journal.has_pending(), "失败的目标必须留着");
    let (again, _) = journal.take_pending();
    assert_eq!(
        again.expect("下一拍必须重试").target,
        None,
        "重试的仍然是同一个目标"
    );
}

/// 一个显式手势内的多次写入只产生一个 Step。
#[test]
fn one_gesture_with_many_writes_commits_one_step() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, false);
    history.note_write(snapshot(1));
    history.note_write(snapshot(2));
    history.note_write(snapshot(3));
    assert_eq!(history.len(), 0, "手势结束之前不得入账");
    assert!(history.end_gesture());
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].snapshot.revision, 3);
    assert_eq!(history.steps[0].label, "param_curve");
    // 结束之后宿主块关：record 标注同一笔，不新增。
    assert_eq!(
        history.record(cursor(2), snapshot(3), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].host_entry, Some(2));
}

/// 空手势（begin → end，没有写入）不产生 Step。
#[test]
fn an_empty_gesture_commits_nothing() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, false);
    assert!(history.end_gesture());
    assert_eq!(history.len(), 0);
    assert!(!history.end_gesture());
}

/// autocommit 手势在第一次写入时就提交；之后的写入仍并入同一步。
#[test]
fn an_autocommit_gesture_commits_on_the_first_write() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, true);
    history.note_write(snapshot(1));
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].host_entry, None);
    history.note_write(snapshot(2));
    assert_eq!(history.len(), 1, "同一步的后续写入不得新增步骤");
    assert_eq!(history.steps[0].snapshot.revision, 2);
    assert_eq!(
        history.record(cursor(2), snapshot(2), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    assert_eq!(history.steps[0].host_entry, Some(2));
}

/// 关块先于 end_undo_group 到达：record 先把开着的动作收口再标注。
#[test]
fn record_closes_an_open_gesture_when_its_host_block_closes_first() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, false);
    history.note_write(snapshot(1));
    assert_eq!(
        history.record(cursor(4), snapshot(1), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].host_entry, Some(4));
    assert!(!history.end_gesture(), "已经收口，end 不得再产生一步");
    assert_eq!(history.len(), 1);
}

/// 两个手势各占一个宿主条目；第二笔的条目必须比第一笔大。
#[test]
fn two_gestures_get_two_distinct_host_entries() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, false);
    history.note_write(snapshot(1));
    history.end_gesture();
    assert_eq!(
        history.record(cursor(2), snapshot(1), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    history.begin_gesture("param_curve", snapshot(1), None, false);
    history.note_write(snapshot(2));
    history.end_gesture();
    assert_eq!(
        history.record(cursor(3), snapshot(2), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    assert_eq!(history.len(), 2);
    assert_eq!(history.steps[0].host_entry, Some(2));
    assert_eq!(history.steps[1].host_entry, Some(3));
    assert_ne!(history.steps[0].gesture, history.steps[1].gesture);
}

/// 宿主没有为块新建条目（同索引）⇒ 原位更新并报告 advanced=false，不弹历史。
#[test]
fn a_host_entry_that_does_not_advance_is_reported_without_popping_history() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    assert_eq!(
        history.record(cursor(2), snapshot(1), "param_curve"),
        RecordOutcome::Recorded { advanced: true }
    );
    assert_eq!(
        history.record(cursor(2), snapshot(2), "param_curve"),
        RecordOutcome::Recorded { advanced: false }
    );
    assert_eq!(history.len(), 1, "不得把上一笔弹掉");
    assert_eq!(history.steps[0].snapshot.revision, 2);
    assert_eq!(history.steps[0].host_entry, Some(2));
}

/// 宿主在回退点截断：新条目占用旧索引时，丢掉它之后的旧记录。
#[test]
fn a_record_at_an_earlier_entry_drops_the_redo_branch() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let _ = history.record(cursor(2), snapshot(2), "param_curve");
    let _ = history.record(cursor(3), snapshot(3), "param_curve");
    let _ = history.record(cursor(4), snapshot(4), "param_curve");
    // 撤销到 2 之后在宿主里做一次新编辑：新条目占用索引 3，并带来一个新 anchor。
    let outcome = history.record(
        CursorReading {
            entry: 3,
            num_entries: 1000,
            anchor: Some(999),
        },
        snapshot(30),
        "param_curve",
    );
    assert_eq!(outcome, RecordOutcome::Recorded { advanced: false });
    assert_eq!(history.len(), 2);
    assert_eq!(history.steps[1].host_entry, Some(3));
    assert_eq!(history.steps[1].snapshot.revision, 30);
}

/// 本地（无宿主）模式：手势按本地历史位置记快照，并标记参数位置。
#[test]
fn a_local_gesture_records_its_position_and_snapshot() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), Some(1), false);
    history.note_write(snapshot(5));
    history.end_gesture();
    assert_eq!(history.len(), 1);
    assert_eq!(history.local_snapshot(1).unwrap().revision, 5);
    assert!(history.is_local_param_position(1));
    assert!(!history.is_local_param_position(0));
    // 淘汰一条之后键整体左移。
    history.shift_local_keys(1);
    assert!(history.local_snapshot(0).is_some());
    assert!(!history.is_local_param_position(1));
    assert!(history.is_local_param_position(0));
}

/// 第一次手势之前必须有基线（撤销掉第一笔要回到的状态）。
#[test]
fn the_first_gesture_records_the_baseline_before_it() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(7), None, false);
    history.note_write(snapshot(8));
    history.end_gesture();
    let _ = history.record(cursor(2), snapshot(8), "param_curve");
    history.observe(cursor(1));
    let (apply, unresolved) = history.take_pending();
    assert!(!unresolved);
    let apply = apply.expect("第一笔之前必须回落到基线");
    assert_eq!(apply.target, None);
    assert_eq!(apply.snapshot.revision, 7);
}

/// 撤销之后画新的一笔：新条目占用旧索引，redo 分支必须被丢掉。
#[test]
fn a_new_gesture_after_undo_drops_the_redo_branch() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    for entry in 2..=4 {
        history.begin_gesture("param_curve", snapshot(entry as u64 - 1), None, false);
        history.note_write(snapshot(entry as u64));
        history.end_gesture();
        assert_eq!(
            history.record(cursor(entry), snapshot(entry as u64), "param_curve"),
            RecordOutcome::Annotated { advanced: true }
        );
    }
    assert_eq!(history.len(), 3);
    // 撤销到 2（宿主游标 2），然后画新的一笔：新条目落在索引 3。
    history.observe(cursor(2));
    let (apply, _) = history.take_pending();
    let apply = apply.expect("undo to entry 2");
    assert_eq!(apply.target, Some(1), "entry 2 对应第一笔手势（gesture 1）");
    history.note_applied(&apply);
    history.begin_gesture("param_curve", snapshot(2), None, false);
    history.note_write(snapshot(30));
    history.end_gesture();
    assert_eq!(
        history.record(
            CursorReading {
                entry: 3,
                num_entries: 1000,
                anchor: Some(900),
            },
            snapshot(30),
            "param_curve"
        ),
        RecordOutcome::Annotated { advanced: false }
    );
    assert_eq!(history.len(), 2, "旧 entry 3/4 属于被截断的 redo 分支");
    assert_eq!(history.steps[0].host_entry, Some(2));
    assert_eq!(history.steps[1].host_entry, Some(3));
    assert_eq!(history.steps[1].snapshot.revision, 30);
}
/// 同一个 anchor 在撤销之后再次出现（重做）必须照常应用同一步。
#[test]
fn a_redo_with_the_same_anchor_applies_the_same_step_again() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let _ = history.record(cursor(2), snapshot(2), "param_curve");
    let _ = history.record(cursor(3), snapshot(3), "param_curve");
    history.observe(cursor(2));
    let (first, _) = history.take_pending();
    let first = first.expect("undo");
    assert_eq!(first.target, Some(1));
    history.note_applied(&first);
    history.observe(cursor(3));
    let (redo, _) = history.take_pending();
    let redo = redo.expect("redo with the same anchor must apply");
    assert_eq!(redo.target, Some(2));
    assert_eq!(redo.snapshot.revision, 3);
}

/// num_entries 之外的 step 已经不在宿主栈上（回退后被新编辑截断），必须剪掉。
#[test]
fn a_cursor_beyond_num_entries_drops_steps_that_left_the_stack() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    for entry in 2..=4 {
        let _ = history.record(cursor(entry), snapshot(entry as u64), "param_curve");
    }
    history.observe(CursorReading {
        entry: 2,
        num_entries: 3,
        anchor: Some(2 * 7 + 1),
    });
    assert_eq!(
        history.len(),
        1,
        "entries 3 and 4 are no longer on the stack"
    );
    let (apply, _) = history.take_pending();
    assert_eq!(
        apply.expect("entry 2 is still on the stack").target,
        Some(1)
    );
}

/// anchor 读不到 ⇒ fail closed：落到基线，绝不把同索引的旧 step 当当前状态。
#[test]
fn a_missing_anchor_fails_closed_to_the_baseline() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let _ = history.record(cursor(2), snapshot(2), "param_curve");
    history.observe(CursorReading {
        entry: 2,
        num_entries: 1000,
        anchor: None,
    });
    let (apply, unresolved) = history.take_pending();
    assert!(!unresolved);
    let apply = apply.expect("anchor missing must fall back to the baseline");
    assert_eq!(apply.target, None);
    assert_eq!(apply.snapshot.revision, 0);
}

/// 更高的 entry 不等于"更早的 step 就是现在"：旧实现的 host_entry <= entry 已删除。
#[test]
fn an_unknown_anchor_does_not_resolve_by_entry_index() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let _ = history.record(cursor(2), snapshot(2), "param_curve");
    history.observe(CursorReading {
        entry: 7,
        num_entries: 1000,
        anchor: Some(999),
    });
    let (apply, _) = history.take_pending();
    let apply = apply.expect("baseline is still a valid answer");
    assert_eq!(apply.target, None, "must not resurrect the step at entry 2");
    assert_eq!(apply.snapshot.revision, 0);
}

/// anchor 缺失的块不得被记成宿主条目（否则数字索引会再被当身份用）。
#[test]
fn a_record_without_an_anchor_never_mints_a_host_entry() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let outcome = history.record(
        CursorReading {
            entry: 5,
            num_entries: 1000,
            anchor: None,
        },
        snapshot(1),
        "param_curve",
    );
    assert!(!outcome.advanced());
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].host_entry, None);
    assert_eq!(history.steps[0].host_anchor, None);
}
