//! Regression tests of the apply-state cache (outbound dedupe).

use super::*;
use hifishifter_plugin_core::sync;

/// **Invariant: the state cache can be read while the timeline lock is held elsewhere**
/// (`plugin_get_apply_state` polls at 4 Hz on the GUI thread; reading `state()` there made an
/// ABBA with the actor). The reader runs on a thread with `recv_timeout`, so a stall becomes a
/// timed assertion instead of a CI hang.
#[test]
fn the_apply_state_is_readable_while_the_timeline_is_locked() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = document.editor_session().unwrap();
    editor.publish_apply_state();

    let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let holder = {
        let editor = editor.clone();
        let released = released.clone();
        std::thread::spawn(move || {
            let _guard = editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let _ = ready_tx.send(());
            while !released.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    };
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("持锁线程必须起来");

    let (tx, rx) = std::sync::mpsc::channel();
    let reader = {
        let editor = editor.clone();
        std::thread::spawn(move || {
            let _ = tx.send(editor.apply_state());
        })
    };
    let payload = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("apply_state 不得等待时间线锁");
    assert_eq!(payload["busy"], serde_json::json!(false));
    reader.join().unwrap();
    released.store(true, Ordering::Release);
    holder.join().unwrap();
    document.close();
}

/// **Invariant: without a cache the answer is `busy`, not an error** (a fresh session would
/// otherwise paint a red status bar although the user did nothing wrong).
#[test]
fn the_apply_cache_reports_busy_instead_of_an_invoke_error() {
    let payload = EditorSession::busy_apply_state();
    assert_eq!(payload["busy"], serde_json::json!(true));
    assert_eq!(payload["connected"], serde_json::json!(true));
    assert_eq!(payload["error"], serde_json::Value::Null);
    assert_eq!(payload["ready"], serde_json::json!(false));

    // Same shape: every field of the real payload needs a counterpart, or the frontend needs
    // special cases.
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = document.editor_session().unwrap();
    let real = editor.state();
    for key in payload.as_object().unwrap().keys() {
        assert!(real.get(key).is_some(), "真载荷缺少字段 {key}");
    }
    document.close();
}

/// Regression: the status bar holds one actionable sentence; long diagnostics go to the log and
/// tooltip only (length is capped to 120 chars at the producer, full text in `"errorDetail"`).
#[test]
fn the_status_bar_never_shows_a_detail() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = document.editor_session().unwrap();
    let detail = "unsupported host region: ".to_owned() + &"x".repeat(400);
    editor.note_render_error(RenderErrorCode::RenderFailed, &detail, detail.clone());
    let state = editor.state();
    let shown = state["error"].as_str().expect("状态栏必须有一句");
    assert!(
        shown.chars().count() <= RENDER_ERROR_SHORT_MAX,
        "状态栏一句最多 {} 字符，实际 {}: {shown}",
        RENDER_ERROR_SHORT_MAX,
        shown.chars().count()
    );
    assert!(!shown.contains(&"x".repeat(100)), "长诊断不许进主行");
    assert_eq!(state["errorCode"], crate::editor::errors::RENDER_FAILED);
    assert_eq!(state["errorDetail"], detail);
    editor.clear_render_error();
    // Only the render layer is cleared: code and long detail reset together.
    let cleared = editor.state();
    assert!(cleared["errorCode"].is_null());
    assert!(cleared["errorDetail"].is_null());
    document.close();
}

/// Regression: the same short sentence counts as "new" only once (4 Hz retries must not flood).
#[test]
fn a_render_error_is_written_to_the_log_once() {
    assert!(render_error_is_new(None, "a"));
    assert!(!render_error_is_new(Some("a"), "a"));
    assert!(render_error_is_new(Some("a"), "b"));
    // Two different errors of equal length after truncation still differ (content, not length).
    assert!(render_error_is_new(Some("a"), "b"));
}
