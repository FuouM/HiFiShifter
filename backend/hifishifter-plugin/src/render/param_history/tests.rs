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
        // Index-independent anchor, simulating the fresh token each gesture writes.
        anchor: Some(entry as u64 * 7 + 1),
    }
}

/// The cursor sequence must translate into the right apply sequence, each target applied once.
#[test]
fn the_cursor_sequence_applies_each_target_once() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    let _ = journal.record(cursor(2), snapshot(2), "param_curve");
    let _ = journal.record(cursor(3), snapshot(3), "param_curve");
    let _ = journal.record(cursor(4), snapshot(4), "param_curve");
    // Undo two steps: 4 -> 2.
    journal.observe(cursor(3));
    let (first, unresolved) = journal.take_pending();
    let first = first.expect("游标 3 必须解析到第 3 条");
    assert!(!unresolved);
    assert_eq!(first.target, Some(2), "entry 3 对应第二笔手势（gesture 2）");
    assert_eq!(first.snapshot.revision, 3);
    journal.note_applied(&first);
    // Observe the same position again: no re-apply.
    journal.observe(cursor(3));
    assert!(journal.take_pending().0.is_none());
    // Undo one more, before our first step => baseline.
    journal.observe(cursor(1));
    let (second, _) = journal.take_pending();
    let second = second.expect("游标 1 必须解析到基线");
    assert_eq!(second.target, None);
    assert_eq!(second.snapshot.revision, 0, "基线是编辑之前的那一份");
    journal.note_applied(&second);
    // Redo back to 4: the target changed again, so it must apply.
    journal.observe(cursor(4));
    let (third, _) = journal.take_pending();
    assert_eq!(third.expect("重做必须应用").target, Some(3));
}

/// After overflowing capacity the last 100 steps still undo correctly.
#[test]
fn an_overflowing_journal_still_undoes_the_last_hundred_steps() {
    let mut journal = ParamHistory::default();
    journal.note_block_open(snapshot(0));
    for entry in 1..=(PARAM_HISTORY_CAPACITY as i32 + 8) {
        let _ = journal.record(cursor(entry), snapshot(entry as u64), "param_curve");
    }
    assert_eq!(journal.len(), PARAM_HISTORY_CAPACITY);
    // The oldest kept entry is 9 (the first 8 of 1..=108 are dropped).
    let oldest = 9;
    journal.observe(cursor(oldest));
    let (apply, unresolved) = journal.take_pending();
    let apply = apply.expect("最旧保留的一条必须还能撤销");
    assert!(!unresolved);
    assert_eq!(apply.target, Some(oldest as u64));
    assert_eq!(apply.snapshot.revision, oldest as u64);
    // One step further => baseline (the dropped entry's snapshot), not "no answer".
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

/// Same index, different state identity => that entry was replaced and must not be revived.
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

/// When a same-index entry is replaced, its redo branch is truncated too.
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
    // Old branch entry 4 must not revive: with the cursor back at 4 the target is still entry 2.
    history.observe(cursor(4));
    let (apply, _) = history.take_pending();
    assert!(
        apply.is_none(),
        "entry 4 was part of the truncated branch and must not be applied again"
    );
}

/// A never-recorded journal produces no apply and no "out of range".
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

/// On apply failure the target is kept (retried next tick), never silently dropped.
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

/// Several writes inside one explicit gesture produce a single Step.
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
    // Host block closes after the end: record annotates the same step, adding none.
    assert_eq!(
        history.record(cursor(2), snapshot(3), "param_curve"),
        RecordOutcome::Annotated { advanced: true }
    );
    assert_eq!(history.len(), 1);
    assert_eq!(history.steps[0].host_entry, Some(2));
}

/// An empty gesture (begin -> end, no writes) produces no Step.
#[test]
fn an_empty_gesture_commits_nothing() {
    let mut history = ParamHistory::default();
    history.begin_gesture("param_curve", snapshot(0), None, false);
    assert!(history.end_gesture());
    assert_eq!(history.len(), 0);
    assert!(!history.end_gesture());
}

/// An autocommit gesture commits on the first write; later writes merge into the same step.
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

/// Block close arrives before end_undo_group: record closes the open gesture, then annotates.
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

/// Two gestures take one host entry each; the second entry must be larger than the first.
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

/// Host created no entry for the block (same index) => update in place, report
/// advanced=false, do not pop history.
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

/// Host truncates at the rewind point: a new entry on an old index drops the later records.
#[test]
fn a_record_at_an_earlier_entry_drops_the_redo_branch() {
    let mut history = ParamHistory::default();
    history.note_block_open(snapshot(0));
    let _ = history.record(cursor(2), snapshot(2), "param_curve");
    let _ = history.record(cursor(3), snapshot(3), "param_curve");
    let _ = history.record(cursor(4), snapshot(4), "param_curve");
    // After undoing to 2, a new host edit takes index 3 and brings a new anchor.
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

/// Local (hostless) mode: gestures record snapshots by local history position.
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
    // After evicting one entry all keys shift left.
    history.shift_local_keys(1);
    assert!(history.local_snapshot(0).is_some());
    assert!(!history.is_local_param_position(1));
    assert!(history.is_local_param_position(0));
}

/// A baseline must exist before the first gesture (the state undoing the first step returns to).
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

/// Drawing a new step after an undo: the new entry takes the old index and the redo branch must go.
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
    // Undo to 2 (host cursor 2), then draw a new step: the new entry lands on index 3.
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
/// The same anchor reappearing after an undo (redo) must apply the same step as usual.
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

/// Steps beyond num_entries are off the host stack (truncated after a rewind): pruned.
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

/// Unreadable anchor => fail closed: fall to the baseline, never a same-index old step.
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

/// A higher entry does not mean "an earlier step is now": no `host_entry <= entry` fallback.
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

/// A block with a missing anchor must not be recorded as a host entry.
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
