//! Verifies renderer assignment notifications and both release orders with real ARA extension
//! callbacks, without faking host model data.

use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::{ExtensionBinding, ExtensionRoles};
use std::sync::{Arc, Mutex};

/// Assignment observer event: `(role bits, region key list)`.
type AssignmentEvents = Arc<Mutex<Vec<(i32, Vec<usize>)>>>;

/// The editor sequence is an actual assignment input too: add/remove must notify, not only regions.
#[test]
fn editor_sequences_notify_without_affecting_playback_roles() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    let (binding, _lease) = ExtensionBinding::new_with_renderer_observer(
        ApiGeneration::V2Final,
        ExtensionRoles::all(),
        ExtensionRoles::EDITOR_RENDERER,
        ExtensionRoles::EDITOR_RENDERER,
        Arc::new(move |role, regions, sequences| {
            captured
                .lock()
                .unwrap()
                .push((role.bits(), regions.to_vec(), sequences.to_vec()))
        }),
    )
    .unwrap();
    let mut identity = 0_u8;
    let key = (&raw mut identity) as usize;
    // SAFETY: the real extension interface and the opaque sequence identity outlive all callbacks.
    unsafe {
        let instance = &*binding.as_raw();
        let api = &*instance.editorRendererInterface;
        api.addRegionSequence.unwrap()(instance.editorRendererRef, key as *mut _);
        api.removeRegionSequence.unwrap()(instance.editorRendererRef, key as *mut _);
    }
    assert_eq!(
        *events.lock().unwrap(),
        [(2, vec![], vec![key]), (2, vec![], vec![])]
    );
}

/// A reentrant observer query must not hold the allocation lock; if it is not released, report
/// a clear failure after a timeout.
#[test]
fn observer_runs_after_assignment_locks_are_released() {
    let target = Arc::new(Mutex::new(None::<std::sync::Weak<ExtensionBinding>>));
    let copied = target.clone();
    let (binding, _lease) = ExtensionBinding::new_with_assignment_observer(
        ApiGeneration::V2Final,
        ExtensionRoles::all(),
        ExtensionRoles::PLAYBACK_RENDERER,
        ExtensionRoles::PLAYBACK_RENDERER,
        Arc::new(move |_, _| {
            let binding = copied.lock().unwrap().as_ref().unwrap().upgrade().unwrap();
            let (send, receive) = std::sync::mpsc::channel();
            let query = std::thread::spawn(move || {
                send.send(binding.assignment_counts()).unwrap();
            });
            assert_eq!(
                receive
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap(),
                (1, 0)
            );
            query.join().unwrap();
        }),
    )
    .unwrap();
    let binding = Arc::new(binding);
    *target.lock().unwrap() = Some(Arc::downgrade(&binding));
    binding
        .add_playback_region(ExtensionRoles::PLAYBACK_RENDERER, 123)
        .unwrap();
}

/// Two playback renderers' host assignments notify separately; no region remains after remove.
#[test]
fn native_assignments_notify_each_renderer_independently() {
    let events_a = Arc::new(Mutex::new(Vec::new()));
    let events_b = Arc::new(Mutex::new(Vec::new()));
    let make = |events: AssignmentEvents| {
        ExtensionBinding::new_with_assignment_observer(
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER,
            ExtensionRoles::PLAYBACK_RENDERER,
            Arc::new(move |role, keys| events.lock().unwrap().push((role.bits(), keys.to_vec()))),
        )
        .unwrap()
    };
    let (binding_a, _lease_a) = make(events_a.clone());
    let (binding_b, _lease_b) = make(events_b.clone());
    let mut identity_a = 0_u8;
    let mut identity_b = 0_u8;
    let key_a = (&raw mut identity_a) as usize;
    let key_b = (&raw mut identity_b) as usize;
    // SAFETY: the extension and lease are alive; region keys are independent addresses passed only
    // as opaque identities.
    unsafe {
        let a = &*binding_a.as_raw();
        let b = &*binding_b.as_raw();
        let api_a = &*a.playbackRendererInterface;
        let api_b = &*b.playbackRendererInterface;
        api_a.addPlaybackRegion.unwrap()(a.playbackRendererRef, key_a as *mut _);
        api_b.addPlaybackRegion.unwrap()(b.playbackRendererRef, key_b as *mut _);
        api_a.removePlaybackRegion.unwrap()(a.playbackRendererRef, key_a as *mut _);
    }
    assert_eq!(*events_a.lock().unwrap(), [(1, vec![key_a]), (1, vec![])]);
    assert_eq!(*events_b.lock().unwrap(), [(1, vec![key_b])]);
}

/// When the controller is destroyed first the interface memory is still kept by the companion,
/// but it must no longer change assignments.
#[test]
fn controller_first_teardown_tombstones_native_assignment_calls() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let copy = events.clone();
    let (binding, lease) = ExtensionBinding::new_with_assignment_observer(
        ApiGeneration::V2Final,
        ExtensionRoles::all(),
        ExtensionRoles::PLAYBACK_RENDERER,
        ExtensionRoles::PLAYBACK_RENDERER,
        Arc::new(move |_, keys| copy.lock().unwrap().push(keys.to_vec())),
    )
    .unwrap();
    let mut identity = 0_u8;
    lease.destroy();
    // SAFETY: the binding keeps the interface storage; destroying the lease only revokes
    // controller access.
    unsafe {
        let instance = &*binding.as_raw();
        let api = &*instance.playbackRendererInterface;
        api.addPlaybackRegion.unwrap()(instance.playbackRendererRef, (&raw mut identity).cast());
    }
    assert_eq!(binding.assignment_counts(), (0, 0));
    assert!(events.lock().unwrap().is_empty());
}

/// When the companion is released first, the controller lease must keep the interface memory
/// until the last host call.
#[test]
fn companion_first_teardown_keeps_native_storage_alive() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let copy = events.clone();
    let (binding, lease) = ExtensionBinding::new_with_assignment_observer(
        ApiGeneration::V2Final,
        ExtensionRoles::all(),
        ExtensionRoles::PLAYBACK_RENDERER,
        ExtensionRoles::PLAYBACK_RENDERER,
        Arc::new(move |_, keys| copy.lock().unwrap().push(keys.to_vec())),
    )
    .unwrap();
    let raw = binding.as_raw();
    drop(binding);
    assert!(lease.storage_is_alive());
    let mut identity = 0_u8;
    let key = (&raw mut identity) as usize;
    // SAFETY: the lease keeps the whole allocation until the call completes.
    unsafe {
        let instance = &*raw;
        let api = &*instance.playbackRendererInterface;
        api.addPlaybackRegion.unwrap()(instance.playbackRendererRef, key as *mut _);
    }
    assert_eq!(*events.lock().unwrap(), [vec![key]]);
    drop(lease);
}
