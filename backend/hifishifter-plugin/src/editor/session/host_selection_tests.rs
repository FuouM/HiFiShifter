//! Regression tests of host selection adoption.

use super::*;

/// **The host selection overrides the plugin selection only when it really changed.**
/// `notifySelection` is a notification, not a setter (`ARAInterface.h:3646-3655`): repeats must
/// not steal back what the user just clicked, while a new host selection must be adopted.
#[test]
fn only_a_changed_host_selection_overrides_the_plugin_selection() {
    let (model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let mut timeline = TimelineState::default();

    // Host reports A for the first time: adopt.
    editor.adopt_host_selection(&mut timeline, Some("A".into()));
    assert_eq!(timeline.selected_clip_id.as_deref(), Some("A"));

    // The user selects B in the plugin.
    timeline.selected_clip_id = Some("B".into());

    // Host repeats A: do not steal back (still B).
    editor.adopt_host_selection(&mut timeline, Some("A".into()));
    assert_eq!(
        timeline.selected_clip_id.as_deref(),
        Some("B"),
        "宿主重复同一个选择不得覆盖用户在插件里的选择"
    );

    // Host reports a new selection C: adopt.
    editor.adopt_host_selection(&mut timeline, Some("C".into()));
    assert_eq!(timeline.selected_clip_id.as_deref(), Some("C"));

    // Host reports an empty selection (legal): do not override.
    timeline.selected_clip_id = Some("D".into());
    editor.adopt_host_selection(&mut timeline, None);
    assert_eq!(
        timeline.selected_clip_id.as_deref(),
        Some("D"),
        "宿主清空选择不得连带清空插件里的选择"
    );

    drop(model);
    editor.close();
}
