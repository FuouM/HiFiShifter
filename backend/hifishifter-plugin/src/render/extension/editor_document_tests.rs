//! Regression tests for the terminal wording of `editor_document` ("never bound" vs "closed").
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/editor_document_tests.md

use super::*;

/// Never bound => `ARA_NOT_BOUND` ("the host has not attached this plug-in to ARA").
#[test]
fn an_instance_that_was_never_bound_says_so() {
    let owner = ExtensionOwner::default();
    // `Arc<DocumentSession>` has no `Debug`, so use `err()` instead of `expect_err()`.
    let error = owner.editor_document().err().expect("未绑定必须报错");
    assert_eq!(
        error,
        crate::editor::errors::ARA_NOT_BOUND.error(),
        "从未绑定不得被表述成「会话已结束」"
    );
    assert_eq!(
        crate::editor::errors::classify_error(&error),
        "terminal",
        "它是终态：宿主不会再给这个组件机会"
    );
    assert_eq!(
        crate::editor::errors::terminal_error_code(&error),
        Some(crate::editor::errors::ARA_NOT_BOUND.code)
    );
}

/// Bound then document closed => still a "session ended" terminal, must NOT degrade to
/// `ARA_NOT_BOUND`. The test pins which message it must not be, not which terminal it is
/// (`FX_PROCESSOR_CLOSED` or `DOCUMENT_CLOSED`).
#[test]
fn a_bound_then_closed_instance_is_not_reported_as_never_bound() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    assert!(owner.editor_document().is_ok(), "夹具必须已绑定");
    document.close();
    let error = owner.editor_document().err().expect("关闭后必须报错");
    assert_ne!(
        error,
        crate::editor::errors::ARA_NOT_BOUND.error(),
        "绑定过又关闭是真的关闭，措辞不得退化成「从未绑定」"
    );
    assert_eq!(
        crate::editor::errors::classify_error(&error),
        "terminal",
        "关闭后的错误必须是终态，否则前端会继续重试"
    );
}

/// `document_closed()` must not clear `bound_once`: the wording of `editor_document()`
/// branches on this monotonic flag, and clearing it would produce a false "never bound".
#[test]
fn document_closed_keeps_the_never_bound_flag_monotonic() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    owner.document_closed();
    let error = owner.editor_document().err().expect("关闭后必须报错");
    assert_ne!(
        error,
        crate::editor::errors::ARA_NOT_BOUND.error(),
        "`document_closed()` 之后仍是「已关闭」，不能变成「从未绑定」"
    );
    assert_eq!(crate::editor::errors::classify_error(&error), "terminal");
    document.close();
}

/// Builds a minimal UI request (only to assert whether it is enqueued; never executed).
fn request(id: u64) -> crate::editor::session::UiRequest {
    let (reply, _rx) = std::sync::mpsc::channel();
    let (events, _ev) = std::sync::mpsc::sync_channel(1);
    crate::editor::session::UiRequest {
        id,
        command: "get_timeline_state".into(),
        args: serde_json::json!({}),
        sink: crate::editor::session::UiSink {
            view_id: "terminal-guard".into(),
            reply,
            events,
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        },
        link: None,
    }
}

/// **Invariant: a terminal session never queues requests.** The guard point is
/// `editor_session()`, which blocks before `enqueue` is reached (the frontend gate in
/// `services/sessionGate.ts` skips IPC, but the backend must still refuse on its own).
#[test]
fn a_terminal_session_never_reaches_the_queue() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().expect("夹具必须已绑定");

    // Enqueue succeeds while open (else the assertions below are insensitive to the defect).
    editor.enqueue(request(1)).expect("活会话必须接受入队");

    document.close();

    // After close: `editor_session()` must fail directly, before any `UiRequest` is built.
    let error = owner
        .editor_session()
        .err()
        .expect("终态会话必须拒绝新的编辑会话入口");
    assert_ne!(
        error,
        crate::editor::errors::ARA_NOT_BOUND.error(),
        "绑定过又关闭的实例必须报「会话已结束」，而不是「从未绑定」"
    );
    assert_eq!(crate::editor::errors::classify_error(&error), "terminal");

    // Even a direct enqueue that bypasses the step above must be refused (`closed` /
    // document-alive double guard).
    let direct = editor.enqueue(request(2));
    assert!(
        direct.is_err(),
        "终态会话的 enqueue 不得静默成功：{direct:?}"
    );
    assert_eq!(
        crate::editor::errors::classify_error(&direct.err().unwrap()),
        "terminal",
        "拒绝入队的错误必须被分类为终态，否则前端会继续重试"
    );
}
