use super::*;

fn ticket(edit: u64, model: u64, epoch: u64) -> RenderTicket {
    RenderTicket {
        edit,
        model,
        epoch,
        input: 7,
    }
}

/// Regression: a temporary PCM revoke is not "the model did not settle" (field case E6: a
/// 1.4 s revoke mid-job made the job exit report code 17). Revoking input only advances
/// `render_epoch`; `model_settled` changes only through a model settle.
#[test]
fn revoking_pcm_keeps_the_model_settled_flag() {
    let document = DocumentSession::new(50_201);
    document.model_settled.store(true, Ordering::Release);
    let epoch = document.render_epoch.load(Ordering::Acquire);
    document.revoke_renderers();
    assert!(
        document.model_settled.load(Ordering::Acquire),
        "收回 PCM 是输入问题，不是模型问题：模型仍然是收口的"
    );
    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch,
        "但成品必须作废：代次前进，出口的票据比较因此自然拒绝它"
    );
    document.close();
}

/// Invariant: 53 instances each reporting one geometry change advance the document-level
/// generation only once (the old per-instance advance woke the editor 53 times: 2031 projection
/// epochs in 6 minutes on site).
#[test]
fn the_document_geometry_revision_moves_once_per_model_generation() {
    let document = DocumentSession::new(50_301);
    let before = document.ui_geometry_revision.load(Ordering::Acquire);
    for _ in 0..53 {
        document.note_document_geometry_changed(7);
    }
    assert_eq!(
        document.ui_geometry_revision.load(Ordering::Acquire),
        before + 1,
        "同一代模型只该推进一次"
    );
    document.note_document_geometry_changed(8);
    assert_eq!(
        document.ui_geometry_revision.load(Ordering::Acquire),
        before + 2,
        "新一代模型必须再推进一次"
    );
    document.close();
}
/// Regression: the model advanced while the render input did not: re-layout silently, never code
/// 17 (field shape: `model was 12->13, edit 107->107, epoch 42->43`, just a host structure jitter).
#[test]
fn a_model_bump_without_an_input_change_is_only_superseded() {
    let before = ticket(107, 12, 42);
    let after = RenderTicket {
        model: 13,
        epoch: 43,
        ..before
    };
    assert_eq!(
        exit_verdict(true, true, before, after),
        ExitVerdict::Superseded,
        "输入没变 ⇒ 只是这一版作废，重排一次就好"
    );
    let changed_input = RenderTicket {
        input: before.input.wrapping_add(1),
        ..after
    };
    assert_eq!(
        exit_verdict(true, true, before, changed_input),
        ExitVerdict::ModelConflict,
        "输入真的变了 ⇒ 必须报给用户"
    );
}
/// Regression: the exit goes by the ticket only. The other half of
/// `revoking_pcm_keeps_the_model_settled_flag`: keeping the bool true is not enough, the exit must
/// not look at it at all.
#[test]
fn the_exit_check_only_looks_at_the_ticket() {
    let before = ticket(107, 4, 166);
    assert_eq!(exit_verdict(true, true, before, before), ExitVerdict::Keep);
    // An edit: this version is void, one re-layout fixes it.
    assert_eq!(
        exit_verdict(true, true, before, ticket(109, 4, 166)),
        ExitVerdict::Superseded,
        "edit 变了只是作废，不是冲突"
    );
    // An input revoke: same (`revoke_snapshots` only advances epoch).
    assert_eq!(
        exit_verdict(true, true, before, ticket(107, 4, 312)),
        ExitVerdict::Superseded,
        "epoch 变了只是作废，不是冲突"
    );
    // The host really changed the model during the job **and** the render input changed: code 17.
    assert_eq!(
        exit_verdict(
            true,
            true,
            before,
            RenderTicket {
                input: 8,
                ..ticket(107, 5, 166)
            }
        ),
        ExitVerdict::ModelConflict,
        "模型与输入都变了才报冲突"
    );
    // Document closed / caller cancelled: silent.
    assert_eq!(
        exit_verdict(false, true, before, before),
        ExitVerdict::Superseded
    );
    assert_eq!(
        exit_verdict(true, false, before, before),
        ExitVerdict::Superseded
    );
}
