use super::*;
use std::cell::Cell;

fn document() -> std::sync::Arc<super::super::document::DocumentSession> {
    super::super::document::DocumentSession::new(50_101)
}

/// 一份最小用户数据：只有一条根（组件状态本来就是按实例裁剪的，形状就该是这样）。
fn payload() -> crate::state_channel::EditState {
    let mut payload = crate::state_channel::EditState::default();
    payload
        .authority
        .roots
        .insert("root-a".into(), Default::default());
    payload
}

/// **回归：同一份用户数据的第二次交付不再合入。**
///
/// 【为什么这条是用户报障的原形】宿主按一次 Ctrl+Z 把同一份组件状态交给现场 52 个
/// 实例。旧实现每次都判定"这和我现在的不一样"（摘要里含 `revision`，而每合入一次
/// 就把它 +1），于是 52 次全量合入 + 146 条渲染失效请求 —— 用户看到的是"宿主卡住
/// 好久"。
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
    // 第一次交付：还没人合入过，必须合入。
    assert!(
        !ExtensionOwner::restore_is_redundant(Some(digest), None, false, Some(&document), ask),
        "还没合入过的载荷必须合入"
    );
    // 模拟第一个实例真的合入了它。
    *document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits) = payload.clone();
    document.note_payload_merged(digest);
    let revision = document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .revision;
    // 第二个实例（自己从没合入过任何东西）拿到同一份载荷。
    assert!(
        ExtensionOwner::restore_is_redundant(Some(digest), None, false, Some(&document), ask),
        "同一份用户数据已经在位，第二个实例不该再合一次"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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

/// **回归：真正的撤销绝不被去重吞掉。**
///
/// 【为什么必须单独钉住】去重的收益是"少算"，代价可能是"吞掉一次撤销"。用户在两
/// 次 `setState` 之间画过线时，宿主交回的那份**旧**载荷正是撤销的目标状态 —— 水位
/// 失配，必须重放。
#[test]
fn a_genuine_undo_is_never_redundant() {
    let document = document();
    let payload = payload();
    let digest = ExtensionOwner::restore_digest(&payload).expect("digest");
    // 上一次合入的正是这一份，水位是当时那一版。
    document.note_payload_merged(digest);
    // 用户此后画了一笔：权威动过，同一份载荷再合一次就是一次真实的回退。
    document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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

/// **回归：还有载荷没合入时不许跳过。**
///
/// 【为什么】"上次合入的就是这一份"不等于"这一份已经在位"：中间可能挂着另一份还
/// 没合入的载荷（宿主图还没长成），而那一份才可能是用户要的结果。跳过它等于把
/// 用户刚做的编辑丢掉。
#[test]
fn a_payload_still_in_flight_is_never_skipped() {
    let document = document();
    let digest = ExtensionOwner::restore_digest(&payload()).expect("digest");
    document.note_payload_merged(digest);
    // 权威动过（水位失配），于是只剩"本实例"那条判据在起作用。
    document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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
