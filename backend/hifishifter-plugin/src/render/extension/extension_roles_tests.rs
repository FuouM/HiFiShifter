//! Contract regression tests for ARA role assignment.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/extension_roles_tests.md

use super::*;
use ara2_bridge::core::ApiGeneration;

/// **Invariant: every role the host assigned has an interface; unassigned roles stay NULL.**
#[test]
fn every_assigned_role_is_served_and_unassigned_ones_are_suppressed() {
    // The fixture owner is already bound; this needs an unbound instance (rebinding is refused).
    let (model, _bound_owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    // Assignment observed in Cubase: editor renderer + editor view (another instance plays).
    let raw = owner
        .bind_to_document(
            document.clone(),
            // Not a hard-coded V2Draft: aarch64 ARA headers lack pre-2.0-Final enum values (see
            // `runtime::lowest_supported_generation`); this tests role assignment, so take the
            // lowest generation the platform offers.
            crate::runtime::lowest_supported_generation(),
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER | ExtensionRoles::EDITOR_VIEW,
            None,
        )
        .expect("绑定必须成功");
    assert!(!raw.is_null());
    // SAFETY: the record is packed; copy it out whole before reading (references to packed
    // fields are UB).
    let instance = unsafe { raw.read_unaligned() };
    assert!(
        !instance.editorRendererInterface.is_null(),
        "已分配的 editor renderer 角色必须给出接口"
    );
    assert!(
        !instance.editorViewInterface.is_null(),
        "已分配的 editor view 角色必须给出接口 —— 宿主打开编辑器时要用它通知选区"
    );
    assert!(
        !instance.editorViewRef.is_null(),
        "view 角色的 ref 必须与接口一起给出"
    );
    // Other half of the contract: roles the host did not assign must be NULL.
    assert!(
        instance.playbackRendererInterface.is_null(),
        "未分配 playback 时不得给出接口"
    );
    assert!(instance.playbackRendererRef.is_null());
    document.close();
}

/// **Invariant: when only playback is assigned, the editor / view roles stay NULL.** Guards
/// against "fill every role" when widening `supported`.
#[test]
fn a_playback_only_assignment_does_not_claim_editor_roles() {
    let (model, _bound_owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .expect("绑定必须成功");
    assert!(!raw.is_null());
    // SAFETY: as above, the packed record is copied out whole.
    let instance = unsafe { raw.read_unaligned() };
    assert!(!instance.playbackRendererInterface.is_null());
    assert!(!instance.playbackRendererRef.is_null());
    assert!(
        instance.editorRendererInterface.is_null(),
        "未分配 editor renderer 时不得给出接口"
    );
    assert!(
        instance.editorViewInterface.is_null(),
        "未分配 editor view 时不得给出接口"
    );
    document.close();
}
