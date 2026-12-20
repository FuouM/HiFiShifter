//! Lifetime tests of `vst3.rs` (component/controller refcounts, initialize/terminate races).

use super::*;
use ara2_bridge::companion::vst3::ffi::ara2_vst3_release;
use hifishifter_plugin::vst3_abi::uid_guid;
use std::sync::atomic::AtomicU32;

/// Creates a component from the real factory and returns its host owning COM reference.
fn create_component() -> *mut c_void {
    let iid = uid_guid(IID_ICOMPONENT);
    let mut component = std::ptr::null_mut();
    // SAFETY: the CID/IID and the output slot live during the synchronous factory call.
    let result = unsafe {
        factory_create_instance(
            std::ptr::null_mut(),
            PROCESSOR_CID.as_ptr().cast(),
            iid.as_ptr().cast(),
            &raw mut component,
        )
    };
    assert_eq!(result, K_RESULT_OK);
    component
}

/// When delivering a controller the factory must consume its own initial reference: after create +
/// QI the host reference is the only one and one host release destroys it. The success branch used
/// to miss the factory-side release, leaking one ConnectionState per controller instance.
#[test]
fn controller_instance_arrives_with_exactly_one_host_reference() {
    let iid = uid_guid(IID_IEDIT_CONTROLLER);
    let mut controller = std::ptr::null_mut();
    // SAFETY: the CID/IID and the output slot live during the synchronous factory call.
    let result = unsafe {
        factory_create_instance(
            std::ptr::null_mut(),
            CONTROLLER_CID.as_ptr().cast(),
            iid.as_ptr().cast(),
            &raw mut controller,
        )
    };
    assert_eq!(result, K_RESULT_OK);
    assert!(!controller.is_null());
    let refcount = unsafe {
        (*controller.cast::<EditController>())
            .refcount
            .load(Ordering::Acquire)
    };
    assert_eq!(refcount, 1, "工厂交付后应只剩宿主那一份引用");
    // After the host lets go the object must really be destroyed (release returning 0 = count zero
    // and dropped).
    assert_eq!(unsafe { edit_controller_release(controller) }, 0);
}

/// Safety RED: only observes the native refcount and does not re-enter the final release in an
/// implementation that is not yet kept alive, which would dangle.
#[test]
fn task38a_initialize_owns_a_short_component_reference_before_querying_host() {
    let component = create_component();
    let host = hifishifter_plugin::test_support::MockHost::new();
    let observed = Arc::new(AtomicI32::new(0));
    let count = observed.clone();
    let raw = component as usize;
    *host.hook.borrow_mut() = Some((
        "api:GetPlayPositionEx".into(),
        Box::new(move || {
            count.store(
                unsafe {
                    (*((raw as *mut c_void).cast::<Processor>()))
                        .refcount
                        .load(Ordering::Acquire)
                },
                Ordering::Release,
            );
        }),
    ));
    let result = unsafe { component_initialize(component, host.context()) };
    let count = observed.load(Ordering::Acquire);
    assert_eq!(unsafe { component_release(component) }, 0);
    assert_eq!(result, K_RESULT_OK);
    assert_eq!(count, 2, "宿主owning引用之外，本次初始化应独立保活插件存储");
}

/// terminate revoking authorization differs from the final release; initialize must not report a
/// closed component as success or reinstall the host reference.
#[test]
fn task38a_initialize_reentrant_terminate_is_rejected_and_does_not_reinstall_host() {
    for terminate in [true, false] {
        let component = create_component();
        let host = hifishifter_plugin::test_support::MockHost::new();
        let raw = component as usize;
        let owner = unsafe { Arc::downgrade(&(*component.cast::<Processor>()).extension_owner) };
        *host.hook.borrow_mut() = Some((
            "api:GetPlayPositionEx".into(),
            Box::new(move || {
                if terminate {
                    unsafe {
                        component_terminate(raw as *mut c_void);
                    }
                } else {
                    owner.upgrade().unwrap().stop_editor();
                }
            }),
        ));
        let result = unsafe { component_initialize(component, host.context()) };
        let closed = unsafe { (*component.cast::<Processor>()).extension_owner.is_closed() };
        let references = host.references();
        let calls = host.calls();
        assert_eq!(unsafe { component_release(component) }, 0);
        assert_eq!(result, K_RESULT_FALSE);
        assert!(closed);
        assert_eq!(references, 1);
        assert_eq!(calls.last().unwrap(), "api:GetPlayPositionEx");
    }
}

/// The real re-entrant final release runs only after the keep-alive completes; the short reference
/// must not leak when the call ends.
#[test]
fn task38a_initialize_survives_reentrant_final_release_and_drops_its_short_reference() {
    let component = create_component();
    let host = hifishifter_plugin::test_support::MockHost::new();
    let raw = component as usize;
    let weak = unsafe { Arc::downgrade(&(*component.cast::<Processor>()).extension_owner) };
    let during = weak.clone();
    let remaining = Arc::new(AtomicU32::new(99));
    let observed = remaining.clone();
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed_alive = alive.clone();
    *host.hook.borrow_mut() = Some((
        "api:GetPlayPositionEx".into(),
        Box::new(move || {
            let count = unsafe { component_release(raw as *mut c_void) };
            observed.store(count, Ordering::Release);
            observed_alive.store(during.upgrade().is_some(), Ordering::Release);
        }),
    ));
    assert_eq!(
        unsafe { component_initialize(component, host.context()) },
        K_RESULT_OK
    );
    assert_eq!(remaining.load(Ordering::Acquire), 1);
    assert!(alive.load(Ordering::Acquire));
    assert!(weak.upgrade().is_none());
    assert_eq!(host.references(), 1);
}

#[test]
fn task38a_initialize_of_a_closed_component_does_not_call_host() {
    let component = create_component();
    let host = hifishifter_plugin::test_support::MockHost::new();
    unsafe {
        component_terminate(component);
    }
    host.reset();
    let result = unsafe { component_initialize(component, host.context()) };
    let calls = host.calls();
    assert_eq!(unsafe { component_release(component) }, 0);
    assert_eq!(result, K_RESULT_FALSE);
    assert!(calls.is_empty());
    assert_eq!(host.references(), 1);
}

/// The IHostApplication QI itself may re-enter terminate; a failed initialize must not leave a host
/// owning reference stored later.
#[test]
fn task38a_initialize_reentry_during_host_application_qi_releases_the_returned_host_reference() {
    let component = create_component();
    let host = hifishifter_plugin::test_support::MockHost::new();
    host.enable_connection_host();
    let raw = component as usize;
    *host.hook.borrow_mut() = Some((
        "QI".into(),
        Box::new(move || unsafe {
            component_terminate(raw as *mut c_void);
        }),
    ));
    let result = unsafe { component_initialize(component, host.context()) };
    let refs = host.references();
    let calls = host.calls();
    assert_eq!(unsafe { component_release(component) }, 0);
    assert_eq!(result, K_RESULT_FALSE);
    assert_eq!(refs, 1, "关闭回调之后QI成功返回的引用也必须立即回收");
    assert_eq!(calls, ["QI"]);
}

/// The factory must not leave its own initial reference behind, or the component and extension are
/// never released.
#[test]
fn host_component_release_drops_the_extension_owner() {
    let component = create_component();
    // SAFETY: component is a valid Processor base returned by the factory.
    let owner = unsafe { Arc::downgrade(&(*component.cast::<Processor>()).extension_owner) };
    // SAFETY: consumes the only host component reference; component is not used afterwards.
    assert_eq!(unsafe { component_release(component) }, 0);
    assert!(owner.upgrade().is_none());
}

/// While the host holds the native ARA entry, releasing the component first must not leave the
/// extension storage dangling.
#[test]
fn host_entry_reference_keeps_the_extension_owner_alive() {
    let component = create_component();
    // SAFETY: the component is alive and query_interface returns a new owning COM reference.
    let (owner, entry) = unsafe {
        let processor = &*component.cast::<Processor>();
        (
            Arc::downgrade(&processor.extension_owner),
            processor
                .entry
                .as_ref()
                .unwrap()
                .query_interface(Ara2Vst3InterfaceKind::PluginEntry2)
                .unwrap(),
        )
    };
    // SAFETY: consumes the host component reference; the entry is still held separately.
    assert_eq!(unsafe { component_release(component) }, 0);
    assert!(owner.upgrade().is_some());
    let mut remaining = 0;
    // SAFETY: finally consumes the entry owning COM reference; its pointer is not accessed again.
    assert_eq!(
        unsafe { ara2_vst3_release(entry, &raw mut remaining) },
        ARA2_VST3_OK
    );
    assert_eq!(remaining, 0);
    assert!(owner.upgrade().is_none());
}

/// A real COM component, a real route lease and a native entry held together; releasing one entry
/// must not affect the same-document / other-document actor.
#[test]
fn task34_real_processor_release_revokes_routes_without_retaining_document() {
    use ara2_bridge::{core::ApiGeneration, plugin::ExtensionRoles};
    use hifishifter_plugin::editor::session::{UiRequest, UiSink};
    use hifishifter_plugin::editor::EditorLink;
    use std::sync::{atomic::AtomicBool, mpsc};
    let model = hifishifter_plugin::ara::model::ModelHandle::new();
    let document = model.session();
    let weak_document = Arc::downgrade(&document);
    let other_model = hifishifter_plugin::ara::model::ModelHandle::new();
    let other_document = other_model.session();
    let components = [create_component(), create_component(), create_component()];
    let mut links = Vec::new();
    let mut editors = Vec::new();
    let mut sinks = Vec::new();
    let mut receivers = Vec::new();
    for (index, component) in components.iter().enumerate() {
        // SAFETY: the three COM owning references returned by the factory live during the loop.
        let processor = unsafe { &*component.cast::<Processor>() };
        processor
            .extension_owner
            .bind_to_document(
                if index == 2 {
                    other_document.clone()
                } else {
                    document.clone()
                },
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::EDITOR_RENDERER,
                None,
            )
            .unwrap();
        let link = Arc::new(EditorLink::default());
        link.bind(std::process::id() as i64, processor.route.token())
            .unwrap();
        let editor = processor.extension_owner.editor_session().unwrap();
        let (reply, rx) = mpsc::channel();
        let (events, _) = mpsc::sync_channel(8);
        let sink = UiSink {
            view_id: format!("task34-com-{index}"),
            reply,
            events,
            closed: Arc::new(AtomicBool::new(false)),
        };
        editor
            .enqueue(UiRequest {
                id: 1,
                command: "get_ui_settings".into(),
                args: serde_json::json!({}),
                sink: sink.clone(),
                link: Some(link.clone()),
            })
            .unwrap();
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap()["ok"],
            true
        );
        links.push(link);
        editors.push(editor);
        sinks.push(sink);
        receivers.push(rx);
    }
    assert!(Arc::ptr_eq(&editors[0], &editors[1]));
    assert!(!Arc::ptr_eq(&editors[0], &editors[2]));
    // The ARA native entry keeps the owner; even if a weak reference can still upgrade, the
    // processor entry must be revoked.
    let (weak_owner, entry) = unsafe {
        let processor = &*components[0].cast::<Processor>();
        (
            Arc::downgrade(&processor.extension_owner),
            processor
                .entry
                .as_ref()
                .unwrap()
                .query_interface(Ara2Vst3InterfaceKind::PluginEntry2)
                .unwrap(),
        )
    };
    assert_eq!(unsafe { component_release(components[0]) }, 0);
    assert!(weak_owner.upgrade().is_some());
    assert!(links[0].owner().is_err());
    assert!(sinks[0].closed.load(Ordering::Acquire));
    assert!(!sinks[1].closed.load(Ordering::Acquire));
    assert!(editors[0]
        .enqueue(UiRequest {
            id: 2,
            command: "get_ui_settings".into(),
            args: serde_json::json!({}),
            sink: sinks[0].clone(),
            link: Some(links[0].clone())
        })
        .is_err());
    document.close();
    assert!(sinks[1].closed.load(Ordering::Acquire));
    assert!(links[1].owner().is_err());
    assert!(links[2].owner().is_ok());
    editors[2]
        .enqueue(UiRequest {
            id: 3,
            command: "get_ui_settings".into(),
            args: serde_json::json!({}),
            sink: sinks[2].clone(),
            link: Some(links[2].clone()),
        })
        .unwrap();
    assert_eq!(
        receivers[2]
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()["ok"],
        true
    );
    drop(document);
    drop(model);
    assert!(
        weak_document.upgrade().is_none(),
        "native entry/actor/route不能强持document"
    );
    let mut remaining = 0;
    assert_eq!(
        unsafe { ara2_vst3_release(entry, &raw mut remaining) },
        ARA2_VST3_OK
    );
    assert_eq!(remaining, 0);
    assert!(weak_owner.upgrade().is_none());
    assert_eq!(unsafe { component_release(components[1]) }, 0);
    assert_eq!(unsafe { component_release(components[2]) }, 0);
    other_document.close();
    drop(other_document);
    drop(other_model);
}

/// The real IComponent getState/setState go through the IBStream ABI; even short reads/writes must
/// save the component range of the shared actor's latest value.
#[test]
fn task34_real_component_state_stream_flushes_and_saves_only_its_scope() {
    use ara2_bridge::{core::ApiGeneration, plugin::ExtensionRoles};
    use hifishifter_plugin::editor::session::{UiRequest, UiSink};
    use hifishifter_plugin::editor::EditorLink;
    use std::sync::{atomic::AtomicBool, mpsc};
    #[repr(C)]
    struct Stream {
        vtable: *const Vtable,
        bytes: Vec<u8>,
        position: usize,
    }
    #[repr(C)]
    struct Vtable {
        query: usize,
        add_ref: usize,
        release: usize,
        read: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
        write: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
        seek: usize,
        tell: usize,
    }
    unsafe extern "system" fn read(
        this: *mut c_void,
        buffer: *mut c_void,
        count: i32,
        actual: *mut i32,
    ) -> i32 {
        let stream = unsafe { &mut *this.cast::<Stream>() };
        let size = (count as usize)
            .min(13)
            .min(stream.bytes.len() - stream.position);
        unsafe {
            std::ptr::copy_nonoverlapping(
                stream.bytes.as_ptr().add(stream.position),
                buffer.cast(),
                size,
            );
            *actual = size as i32;
        }
        stream.position += size;
        K_RESULT_OK
    }
    unsafe extern "system" fn write(
        this: *mut c_void,
        buffer: *mut c_void,
        count: i32,
        actual: *mut i32,
    ) -> i32 {
        let stream = unsafe { &mut *this.cast::<Stream>() };
        let size = (count as usize).min(11);
        stream
            .bytes
            .extend_from_slice(unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), size) });
        unsafe {
            *actual = size as i32;
        }
        K_RESULT_OK
    }
    let vtable = Vtable {
        query: 0,
        add_ref: 0,
        release: 0,
        read,
        write,
        seek: 0,
        tell: 0,
    };
    let (model, old_owners, ids) = hifishifter_plugin::test_support::workspace_fixture();
    let document = model.session();
    for owner in old_owners {
        owner.stop_editor();
    }
    let components = [create_component(), create_component()];
    let mut links = Vec::new();
    for (index, component) in components.iter().enumerate() {
        // SAFETY: the processor COM owning reference returned by the factory is still held by this
        // test.
        let processor = unsafe { &*component.cast::<Processor>() };
        let raw = processor
            .extension_owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
                None,
            )
            .unwrap();
        let key = (&*ids[index] as *const u8) as u64;
        unsafe {
            let ext = &*raw;
            ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
                ext.playbackRendererRef,
                key as *mut _,
            );
        }
        let link = Arc::new(EditorLink::default());
        link.bind(std::process::id() as i64, processor.route.token())
            .unwrap();
        links.push(link);
    }
    let editor = document.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "task34-state-stream".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let request = |id, command: &str, args| {
        editor
            .enqueue(UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: Some(links[0].clone()),
            })
            .unwrap();
        let response = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let timeline = request(1, "get_timeline_state", serde_json::json!({}));
    for (index, volume) in [0.5, 0.25].into_iter().enumerate() {
        request(
            2,
            "set_track_state",
            serde_json::json!({"trackId":timeline["tracks"][index]["id"],"volume":volume}),
        );
    }
    for (index, id) in ["track", "b"].into_iter().enumerate() {
        let mut stream = Stream {
            vtable: &vtable,
            bytes: Vec::new(),
            position: 0,
        };
        assert_eq!(
            unsafe { (COMPONENT_VTBL.get_state)(components[index], (&raw mut stream).cast()) },
            K_RESULT_OK
        );
        let length = u32::from_le_bytes(stream.bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(stream.bytes.len(), length + 4);
        // Must go through the same unwrap implementation: the host stores wrapped bytes (container
        // plus optional compression), not bare JSON.
        let saved: serde_json::Value =
            hifishifter_plugin::decode_component_state_json(&stream.bytes[4..]);
        // Authority parameters are archived by stable host identity (v7); still prove the IBStream
        // saves only the current component range.
        assert_eq!(
            saved["version"].as_u64(),
            Some(hifishifter_plugin::state_channel::STATE_VERSION)
        );
        assert_eq!(saved["edits"]["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(saved["edits"]["tracks"][0]["id"], id);
        assert_eq!(
            saved["edits"]["tracks"][0]["volume"],
            if index == 0 { 0.5 } else { 0.25 }
        );
        assert_eq!(saved["edits"]["bindings"].as_object().unwrap().len(), 1);
        // `regions` is a per-frame derived projection cache and is not archived. Parameter authority
        // lives only in `edits.authority`, keyed by root track id: each component may store only its
        // own roots. Without curves the authority is absent (an empty `roots` is not serialized), so
        // assert only that every root present belongs to this component.
        let roots = saved["edits"]["authority"]["roots"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(
            roots.keys().all(|key| key == id),
            "保存了另一个组件的参数权威：{:?}",
            roots.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            unsafe { (COMPONENT_VTBL.set_state)(components[index], (&raw mut stream).cast()) },
            K_RESULT_OK
        );
    }
    document.close();
    for component in components {
        assert_eq!(unsafe { component_release(component) }, 0);
    }
}

/// A restore failure on the controller channel must enter the shared reading: both channels read
/// the same payload and fail on the same thing; if only the component channel recorded
/// `note_restore_failed`, hosts using only the controller channel would never see the
/// `restore_unresolved` banner.
#[test]
fn a_controller_channel_restore_failure_is_recorded_in_the_shared_status() {
    let owner = Arc::new(hifishifter_plugin::render::extension::ExtensionOwner::default());
    let link = hifishifter_plugin::editor::EditorLink::for_owner(&owner).unwrap();
    let controller = EditController {
        vtbl: &EDIT_CONTROLLER_VTBL,
        refcount: AtomicI32::new(1),
        connection_vtbl: &CONTROLLER_CONNECTION_VTBL,
        connection: Default::default(),
        editor_link: link,
        pending_state: std::sync::Mutex::new(None),
    };
    assert_eq!(owner.restore_status_name(), "never");
    controller.restore_bytes(b"this is not a component state".to_vec());
    assert_eq!(
        owner.restore_status_name(),
        "failed",
        "控制器通道的失败必须与组件通道一样可见"
    );
}
