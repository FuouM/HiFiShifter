use super::*;
use hifishifter_plugin_core::sync;
use std::cell::Cell;

fn document() -> std::sync::Arc<super::super::document::DocumentSession> {
    super::super::document::DocumentSession::new(50_101)
}

/// Minimal user data: a single root (component state is trimmed per instance anyway).
fn payload() -> crate::state_channel::EditState {
    let mut payload = crate::state_channel::EditState::default();
    payload
        .authority
        .roots
        .insert("root-a".into(), Default::default());
    payload
}

/// Regression: a second delivery of the same user data is not merged again. One host
/// Ctrl+Z hands the same component state to 52 instances; the old digest included
/// `revision`, so each merge made the next look different (52 merges, 146 invalidations).
#[test]
fn the_same_payload_does_not_advance_the_edit_revision() {
    let document = document();
    let payload = payload();
    let digest = ExtensionOwner::restore_digest(&payload).expect("digest");
    let asked = Cell::new(0);
    let ask = || {
        asked.set(asked.get() + 1);
        true
    };
    // First delivery: nothing merged yet, must merge.
    assert!(
        !ExtensionOwner::restore_is_redundant(Some(digest), None, false, Some(&document), ask),
        "还没合入过的载荷必须合入"
    );
    // Simulate the first instance having merged it.
    *document.edits.lock_or_recover_ranked(sync::LockRank::Edits) = payload.clone();
    document.note_payload_merged(digest);
    let revision = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .revision;
    // A second instance (never merged anything itself) gets the same payload.
    assert!(
        ExtensionOwner::restore_is_redundant(Some(digest), None, false, Some(&document), ask),
        "同一份用户数据已经在位，第二个实例不该再合一次"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision,
        revision,
        "跳过合入不得推进权威水位"
    );
    assert_eq!(
        asked.get(),
        0,
        "文档级判据一旦成立，就不该再算一次在线权威的完整摘要"
    );
    document.close();
}

/// Regression: a genuine undo is never swallowed by deduplication. If the user drew
/// between two `setState` calls, the host's **old** payload is the undo target; the
/// watermark mismatches and it must be replayed.
#[test]
fn a_genuine_undo_is_never_redundant() {
    let document = document();
    let payload = payload();
    let digest = ExtensionOwner::restore_digest(&payload).expect("digest");
    // The last merge was exactly this payload; the watermark is that version.
    document.note_payload_merged(digest);
    // The user then drew: authority moved, so merging the same payload again is a real rollback.
    document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .revision += 1;
    let asked = Cell::new(0);
    assert!(
        !ExtensionOwner::restore_is_redundant(
            Some(digest),
            Some(digest),
            false,
            Some(&document),
            || {
                asked.set(asked.get() + 1);
                true
            },
        ),
        "权威动过之后，同一份载荷必须重放"
    );
    assert_eq!(
        asked.get(),
        1,
        "本实例这条判据必须真的问一次在线权威，否则它只是在猜"
    );
    document.close();
}

/// Regression: never skip while another payload is still unmerged. "Last merged was this
/// one" does not mean "this one is in place"; a pending payload may be what the user wants.
#[test]
fn a_payload_still_in_flight_is_never_skipped() {
    let document = document();
    let digest = ExtensionOwner::restore_digest(&payload()).expect("digest");
    document.note_payload_merged(digest);
    // Authority moved (watermark mismatch), so only the per-instance criterion applies.
    document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .revision += 1;
    assert!(
        !ExtensionOwner::restore_is_redundant(
            Some(digest),
            Some(digest),
            true,
            Some(&document),
            || false,
        ),
        "还有载荷挂着没合入时，不许把新到的那份判成重复"
    );
    document.close();
}

/// Regression: a pending component state equal to the archive that was just merged is consumed
/// without locking `pending_restore` twice. Hosts deliver both when they reopen a project.
#[test]
fn a_pending_payload_equal_to_the_merged_archive_is_consumed_without_deadlock() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    document.model_settled.store(false, Ordering::Release);
    owners[0]
        .restore_state(&payload().encode().unwrap())
        .unwrap();
    assert!(owners[0].has_pending_restore());
    let digest = {
        let pending = owners[0].pending_restore.lock_or_recover();
        ExtensionOwner::restore_digest(pending.as_ref().expect("pending")).expect("digest")
    };
    document.note_payload_merged(digest);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let (owner, doc) = (owners[0].clone(), document.clone());
    let worker = std::thread::spawn(move || {
        let _ = done_tx.send(owner.merge_pending_restore(&doc).is_ok());
    });
    assert_eq!(
        done_rx.recv_timeout(std::time::Duration::from_secs(3)),
        Ok(true),
        "merge_pending_restore deadlocked on pending_restore"
    );
    worker.join().unwrap();
    assert!(!owners[0].has_pending_restore());
    document.close();
}
