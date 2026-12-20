use super::*;

/// Tracks with the same name/source must not merge, and several renderers must not show one
/// region twice.
#[test]
fn shared_source_tracks_form_one_deduplicated_document_workspace() {
    let (model, owners, ids, _) = fixture();
    let document = model.session();
    let (second, _other_owners, _other_ids, _other_interfaces) = fixture();
    assert_ne!(document.id, second.session().id);
    assert!(document
        .workspace_scope()
        .unwrap()
        .regions
        .is_disjoint(&second.session().workspace_scope().unwrap().regions));
    let extra = Arc::new(ExtensionOwner::default());
    let raw = extra
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    let key = (&*ids[0] as *const u8) as u64;
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    assert_eq!(document.workspace_scope().unwrap().regions.len(), 2);
    let timeline = document.workspace_timeline().unwrap();
    assert_eq!(timeline.tracks.len(), 2);
    assert_eq!(timeline.clips.len(), 2);
    assert_eq!(timeline.tracks[0].id, "a");
    assert_eq!(timeline.tracks[1].id, "b");
    owners[0].stop_editor();
    extra.stop_editor();
    let left = document.workspace_timeline().unwrap();
    assert_eq!(left.tracks.len(), 1);
    assert_eq!(left.tracks[0].id, "b");
}
/// A real assignment removal bumps the scope version, an empty scope never falls back to the whole
/// document, and a closed document is refused explicitly.
#[test]
fn assignments_and_component_close_revoke_workspace_scope_without_global_fallback() {
    let (model, owners, ids, interfaces) = fixture();
    let document = model.session();
    let before = document.scope_revision.load(Ordering::Acquire);
    let key = (&*ids[0] as *const u8) as u64;
    unsafe {
        let ext = &*interfaces[0];
        ((*ext.playbackRendererInterface)
            .removePlaybackRegion
            .unwrap())(ext.playbackRendererRef, key as *mut _);
    }
    assert!(document.scope_revision.load(Ordering::Acquire) > before);
    owners[1].stop_editor();
    let empty = document.workspace_timeline().unwrap();
    assert!(empty.clips.is_empty());
    assert!(empty.tracks.is_empty());
    document.close();
    assert!(document.workspace_scope().is_err());
}
