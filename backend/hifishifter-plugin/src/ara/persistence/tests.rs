use super::*;
use hifishifter_plugin_core::sync::{self, MutexExt};

#[test]
fn storing_after_the_document_is_gone_yields_an_empty_payload_instead_of_failing() {
    let mut provider = {
        let document = DocumentSession::new(1);
        ArchivePersistence::new(&document)
    };
    // Document gone: empty payload plus success (no "plugin archive failed" prompt).
    assert!(provider.store_document().unwrap().is_empty());
}

#[test]
fn restoring_after_the_document_is_gone_reports_the_real_reason() {
    let mut provider = {
        let document = DocumentSession::new(1);
        ArchivePersistence::new(&document)
    };
    let error = provider.restore_document(&[1, 2, 3]).unwrap_err();
    assert!(
        format!("{error:?}").contains("destroyed before its archive"),
        "恢复必须有可读的原因：{error:?}"
    );
}

#[test]
fn an_empty_archive_is_a_no_op_even_with_a_live_document() {
    let document = DocumentSession::new(1);
    let mut provider = ArchivePersistence::new(&document);
    // An empty payload means no archive content: a no-op success, not a decode failure.
    assert!(provider.restore_document(&[]).is_ok());
    assert!(document.pending_archive_restore.lock_or_recover().is_none());
}

/// An encoded archive restores and is held at document level until the model graph is ready.
#[test]
fn an_archive_round_trips_through_encode_and_restore() {
    use std::sync::atomic::Ordering;

    let document = DocumentSession::new(1);
    // `encode_archive` is allowed only once the host graph is ready.
    document.model_settled.store(true, Ordering::Release);

    let mut provider = ArchivePersistence::new(&document);
    let bytes = provider.store_document().expect("archive encodes");
    assert!(!bytes.is_empty(), "存档必须产出实际载荷");

    // Restore into a fresh document: the payload is held, not applied at once.
    let restored = DocumentSession::new(2);
    let mut consumer = ArchivePersistence::new(&restored);
    consumer.restore_document(&bytes).expect("archive restores");
    assert!(
        restored.pending_archive_restore.lock_or_recover().is_some(),
        "恢复必须暂存到文档级，等 `prepare_renderers` 收口时再合入"
    );
}

/// A partial store carries only the selected modification parameters.
#[test]
fn a_partial_store_keeps_only_the_selected_modification_parameters() {
    use std::sync::atomic::Ordering;
    let document = DocumentSession::new(1);
    document.model_settled.store(true, Ordering::Release);
    {
        // Selection is by modification, authority by root track (linked via `track_bindings`).
        *document.track_bindings.lock_or_recover() = std::collections::BTreeMap::from([
            (
                "root-a".to_owned(),
                vec![("a".to_owned(), "src".to_owned())],
            ),
            (
                "root-b".to_owned(),
                vec![("b".to_owned(), "src".to_owned())],
            ),
        ]);
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .write_range("root-a", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
            .unwrap();
        edits
            .authority
            .write_range("root-b", "pitch", 0, &[64., 66.], &[true; 2], 0.0)
            .unwrap();
    }
    let selected = std::collections::BTreeSet::from(["a".to_owned()]);
    let bytes = document.encode_partial(Some(&selected), false).unwrap();
    let payload: serde_json::Value = crate::state_codec::decode(&bytes).unwrap();
    // Decode back to `EditState`, not JSON paths.
    let trimmed: crate::state_channel::EditState =
        serde_json::from_value(payload["edits"].clone()).unwrap();
    assert_eq!(trimmed.authority.roots.len(), 1, "只应带上被选中的那一条");
    assert!(trimmed.authority.root("root-a").is_some());
    assert!(trimmed.authority.root("root-b").is_none());
    assert!(payload["edits"]["params"].as_object().unwrap().is_empty());
}

/// A partial restore remaps `archive -> current` ids (`ARAInterface.h:2291-2294`).
#[test]
fn a_partial_restore_remaps_archive_ids_onto_current_ids() {
    use std::sync::atomic::Ordering;
    let source = DocumentSession::new(1);
    source.model_settled.store(true, Ordering::Release);
    // Declare the binding: `encode_partial` retains only roots this instance serves.
    source
        .track_bindings
        .lock_or_recover()
        .insert("root-a".into(), vec![("a".into(), "ara://source".into())]);
    source
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .write_range("root-a", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
        .unwrap();
    let bytes = source.encode_partial(None, false).unwrap();

    let target = DocumentSession::new(2);
    target.model_settled.store(true, Ordering::Release);
    target.restore_archive_partial(&bytes, &[]).unwrap();
    target.prepare_renderers();
    let edits = target.edits.lock_or_recover_ranked(sync::LockRank::Edits);
    // Curves carry no id to remap (the authority key is root, param, project seconds); pin that
    // the payload is merged with its curves.
    assert!(
        edits.authority.root("root-a").is_some(),
        "部分存档的根必须合入"
    );
    assert!(!edits.authority.is_pristine(), "合入之后权威不得是空的");
}

/// An archive arriving before the graph is ready (no owner yet) is held at document level,
/// not dropped or failed.
#[test]
fn an_archive_arriving_before_the_graph_is_ready_is_held_not_dropped() {
    use std::sync::atomic::Ordering;
    let document = DocumentSession::new(7);
    document.model_settled.store(true, Ordering::Release);
    document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .write_range("root-held", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
        .unwrap();
    // The payload must come from another document: storing and reading back the same one is
    // ignored as an echo (correct G5 behaviour).
    let source = DocumentSession::new(70);
    source.model_settled.store(true, Ordering::Release);
    source
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .write_range("root-held", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
        .unwrap();
    let mut provider = ArchivePersistence::new(&source);
    let bytes = provider.store_document().expect("archive encodes");
    let mut consumer = ArchivePersistence::new(&document);
    *document.pending_archive_restore.lock_or_recover() = None;
    consumer.restore_document(&bytes).expect("restore succeeds");
    let held = document.pending_archive_restore.lock_or_recover();
    assert!(
        held.is_some(),
        "没有 owner 时载荷必须留在文档级等待下一次收口"
    );
    drop(held);

    // Close: still no owner, so the payload stays and `ready` must be true.
    document.prepare_renderers();
    assert!(
        document.pending_archive_restore.lock_or_recover().is_some(),
        "没有 owner 时不得把载荷丢掉：下一次收口还要再试"
    );
    assert!(
        document.model_settled.load(Ordering::Acquire),
        "`ready` 是 ensure_loaded 判断\"宿主是否交付了输入\"的依据，假它就是一份 \
             Conflict；它只能由 prepare_renderers 置真（ARAInterface.h:2954-2958 要求 \
             插件\"尽量恢复\"而不是把实例打死）"
    );
}

/// A partial archive merges before the full one (`ARAInterface.h:2925-2929`); both survive
/// the close. Asserts on the authority table, not `params`, since only the order matters.
#[test]
fn a_partial_archive_is_merged_before_the_full_archive() {
    use std::sync::atomic::Ordering;
    let document = DocumentSession::new(8);
    document.model_settled.store(true, Ordering::Release);
    {
        *document.track_bindings.lock_or_recover() = std::collections::BTreeMap::from([
            (
                "root-partial".to_owned(),
                vec![("partial".to_owned(), "src".to_owned())],
            ),
            (
                "root-full".to_owned(),
                vec![("full".to_owned(), "src".to_owned())],
            ),
        ]);
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .write_range("root-partial", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
            .unwrap();
        edits
            .authority
            .write_range("root-full", "pitch", 0, &[70., 72.], &[true; 2], 0.0)
            .unwrap();
    }
    let partial = document
        .encode_partial(
            Some(&std::collections::BTreeSet::from(["partial".to_owned()])),
            false,
        )
        .unwrap();
    let mut full = crate::state_channel::EditState::default();
    full.authority
        .write_range("root-partial", "pitch", 0, &[61., 63.], &[true; 2], 0.0)
        .unwrap();
    full.authority
        .write_range("root-full", "pitch", 0, &[71., 73.], &[true; 2], 0.0)
        .unwrap();
    let full = full.encode().unwrap();

    // Enqueued in reverse order: full first, then partial.
    document.restore_archive(&full).unwrap();
    document.restore_archive_partial(&partial, &[]).unwrap();

    document.prepare_renderers();
    let edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
    assert!(
        edits.authority.root("root-partial").is_some(),
        "部分存档带上的根必须存活（它不得被整份存档冲掉）"
    );
    assert!(
        edits.authority.root("root-full").is_some(),
        "整份存档的状态也必须合入"
    );
}

/// A failed partial restore must not leave the instance "not ready" (`ARAInterface.h:2954-2958`).
#[test]
fn a_failed_partial_restore_leaves_the_instance_serving() {
    use std::sync::atomic::Ordering;
    let document = DocumentSession::new(9);
    document.model_settled.store(true, Ordering::Release);
    {
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .write_range("root-keep", "pitch", 0, &[60., 62.], &[true; 2], 0.0)
            .unwrap();
    }
    // Bad payload (not this plugin's format): ignore and succeed; an error would make the host
    // abort region delivery.
    assert!(document
        .restore_archive_partial(b"not-an-archive", &[])
        .is_ok());
    // A bad payload must not enter the pending queue or affect `ready`.
    assert!(
        document
            .pending_partial_restore
            .lock_or_recover()
            .is_empty(),
        "解码失败的载荷不该排队：合入它只会再造一次失败"
    );
    document.prepare_renderers();
    assert!(
        document.model_settled.load(Ordering::Acquire),
        "恢复失败也必须保持就绪： ready=false 会让 ensure_loaded 报 Conflict，\
             而它只能由 prepare_renderers 置真（实例可能永久砖化）"
    );
    assert!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .root("root-keep")
            .is_some(),
        "failed 恢复不得顺手清掉已有的参数权威"
    );
}

/// Parameter changes are queued as ARA notifications (hosts storing deltas only save what they
/// were told changed).
#[test]
fn parameter_changes_are_queued_for_the_host() {
    let document = DocumentSession::new(1);
    document.notify_parameters_changed();
    let emitter = ara2_bridge::plugin::UpdateEmitter::new();
    document.set_update_emitter(emitter.clone());
    document.notify_parameters_changed();
    assert!(
        emitter.pending_count() >= 1,
        "文档级持久状态变化必须排队，否则只存增量的宿主会丢数据"
    );
}

/// A graph that is not ready degrades to a valid payload instead of reporting failure.
#[test]
fn archiving_degrades_to_a_valid_payload_while_the_host_graph_is_not_ready() {
    let document = DocumentSession::new(1);
    let mut provider = ArchivePersistence::new(&document);
    let bytes = provider
        .store_document()
        .expect("存档不能因为图未就绪而失败");
    let mut restored = crate::state_channel::EditState::default();
    restored
        .restore(&bytes)
        .expect("降级载荷仍必须是可解析的 EditState");
}
