//! Two end-to-end cases of `HostEntry` (the ARA <-> VST3 COM entry), moved with the shell from the
//! shared layer. They drive the COM surface of `ara_entry.rs` with the real C++ companion shim;
//! the binding decisions themselves stay covered by `ara/binder.rs` in the shared layer.

use super::*;
use crate::ara_entry::HostEntry;
use ara2_bridge::companion::vst3::ffi::{ara2_vst3_plugin_entry_bind, ARA2_VST3_OK};
use ara2_bridge::companion::{CompanionFactory, CompanionRoles};
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::{FactoryBuilder, PluginBuilder};
use ara2_bridge::sys::*;

/// A real empty-document binding must also receive destruction; no guessing the document from the
/// first region assignment.
#[test]
fn bound_native_entry_is_tombstoned_by_actual_document_teardown() {
    let _registry = hifishifter_plugin::test_support::shared_assert_registry();
    let factory = Box::leak(Box::new(
        FactoryBuilder::new("org.hfs.bound", "org.hfs.bound.archive")
            .display(
                "bound",
                "HiFiShifter",
                "https://github.com/ARounder-183/HiFiShifter",
                "1",
            )
            .document_controller(|| {
                let model = hifishifter_plugin::ara::model::ModelHandle::new();
                let session = model.session();
                PluginBuilder::new(model)
                    .controller_identity(move |key| session.register(key))
                    .build()
            })
            .build()
            .unwrap(),
    ));
    factory
        .entry()
        .initialize(
            ApiGeneration::V2Final,
            hifishifter_plugin::test_support::assert_address(),
        )
        .unwrap();
    let mut fixture = hifishifter_plugin::test_support::HostFixture::new(vec![]);
    let host = fixture.instance();
    let properties = ARADocumentProperties {
        structSize: std::mem::size_of::<ARADocumentProperties>(),
        name: c"bound empty".as_ptr(),
    };
    // SAFETY: the test host, factory and properties stay alive until the actual controller ends.
    let raw = unsafe {
        (factory
            .raw_copy()
            .createDocumentControllerWithDocument
            .unwrap())(&host, &properties)
    };
    assert!(!raw.is_null());
    // SAFETY: the native factory returns a complete packed instance.
    let controller = unsafe { raw.read_unaligned() };
    let document = hifishifter_plugin::render::document::DocumentSession::lookup(
        controller.documentControllerRef as usize,
    )
    .unwrap();
    // SAFETY: the test factory backing is kept until the process ends.
    let association = unsafe { CompanionFactory::from_raw("bound", &*factory.as_raw()) }.unwrap();
    let owner = Arc::new(ExtensionOwner::default());
    // `HostEntry` builds the companion itself (it must rebuild on project reopen), so pass the raw
    // factory.
    let entry = HostEntry::new(association, CompanionRoles::all(), "bound", owner.clone()).unwrap();
    // The probe must point at the binding that is really bound (inside `HostEntry`).
    let probe = entry
        .lifetime_probe()
        .expect("HostEntry 必须持有初始绑定探针");
    let mut extension_raw = std::ptr::null();
    // SAFETY: the real C++ shim calls the real product bind; the controller is alive and registered.
    assert_eq!(
        unsafe {
            ara2_vst3_plugin_entry_bind(
                entry.as_raw(),
                controller.documentControllerRef.cast(),
                7,
                1,
                1,
                &raw mut extension_raw,
            )
        },
        ARA2_VST3_OK
    );
    assert!(!extension_raw.is_null());
    assert!(probe.controller_alive());
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    hifishifter_plugin::test_support::register_region_owner(key, document.id, 0).unwrap();
    // SAFETY: extension and controller are retained; the region is only an opaque identity.
    unsafe {
        let extension = extension_raw
            .cast::<ARAPlugInExtensionInstance>()
            .read_unaligned();
        ((*extension.playbackRendererInterface)
            .addPlaybackRegion
            .unwrap())(extension.playbackRendererRef, key as *mut _);
    }
    assert_eq!(owner.assignments_snapshot(1), &[key]);
    // SAFETY: the actual controller destructor invokes ModelHandle::destroy_document.
    unsafe {
        ((*controller.documentControllerInterface)
            .destroyDocumentController
            .unwrap())(controller.documentControllerRef)
    };
    assert!(owner.has_no_assignments());
    assert!(owner.assigned_regions().is_err());
    assert!(!probe.controller_alive());
    // SAFETY: the native entry still keeps the companion storage; after the document is destroyed
    // the callback must be rejected by the tombstone.
    unsafe {
        let extension = extension_raw
            .cast::<ARAPlugInExtensionInstance>()
            .read_unaligned();
        ((*extension.playbackRendererInterface)
            .addPlaybackRegion
            .unwrap())(extension.playbackRendererRef, key as *mut _);
    }
    assert!(owner.has_no_assignments());
    drop(entry);
    drop(owner);
    factory.entry().uninitialize().unwrap();
}

/// Reopening a project: after the previous document closes, the same instance must bind again.
///
/// The companion `bound` flag is one-shot (not even `Drop` resets it), and a reopened project
/// reuses the same processor, so the second `bind` is rejected as "already bound". The old version
/// took that for a duplicate host bind and handed a null extension instance to the host, so the
/// plugin loaded but never bound. This runs the real C++ shim: first bind succeeds -> close the
/// document (`closed = true`, binding kept) -> bind again must succeed after resetting the
/// companion, not return null.
#[test]
fn a_reopened_document_rebinds_through_a_reset_companion() {
    use ara2_bridge::companion::CompanionFactory;
    use ara2_bridge::plugin::PluginBuilder;

    let _registry = hifishifter_plugin::test_support::shared_assert_registry();
    let factory = Box::leak(Box::new(
        FactoryBuilder::new("org.hfs.rebind", "org.hfs.rebind.archive")
            .display(
                "rebind",
                "HiFiShifter",
                "https://github.com/ARounder-183/HiFiShifter",
                "1",
            )
            .document_controller(|| {
                let model = hifishifter_plugin::ara::model::ModelHandle::new();
                let session = model.session();
                PluginBuilder::new(model)
                    .controller_identity(move |key| session.register(key))
                    .build()
            })
            .build()
            .unwrap(),
    ));
    factory
        .entry()
        .initialize(
            ApiGeneration::V2Final,
            hifishifter_plugin::test_support::assert_address(),
        )
        .unwrap();
    let mut fixture = hifishifter_plugin::test_support::HostFixture::new(vec![]);
    let host = fixture.instance();
    let properties = ARADocumentProperties {
        structSize: std::mem::size_of::<ARADocumentProperties>(),
        name: c"rebind".as_ptr(),
    };
    // SAFETY: the test host, factory and properties stay alive until the controller ends.
    let raw = unsafe {
        (factory
            .raw_copy()
            .createDocumentControllerWithDocument
            .unwrap())(&host, &properties)
    };
    assert!(!raw.is_null());
    // SAFETY: the native factory returns a complete packed instance.
    let controller = unsafe { raw.read_unaligned() };
    // SAFETY: the test factory backing is kept until the process ends.
    let association = unsafe { CompanionFactory::from_raw("rebind", &*factory.as_raw()) }.unwrap();
    let owner = Arc::new(ExtensionOwner::default());
    let entry =
        HostEntry::new(association, CompanionRoles::all(), "rebind", owner.clone()).unwrap();

    let mut first = std::ptr::null();
    // SAFETY: the controller is alive and registered.
    assert_eq!(
        unsafe {
            ara2_vst3_plugin_entry_bind(
                entry.as_raw(),
                controller.documentControllerRef.cast(),
                7,
                1,
                1,
                &raw mut first,
            )
        },
        ARA2_VST3_OK
    );
    assert!(!first.is_null(), "第一次绑定必须成功");
    assert_eq!(owner.companion_reset_count(), 0);

    // Project closed: the document revokes its lease and the instance is closed (the binding is
    // kept for the host's last few callbacks).
    owner.document_closed();
    assert!(owner.was_bound_before(), "历史事实不回落");
    assert!(
        owner.existing_binding_raw().is_none(),
        "关闭后不再复用旧实例指针"
    );

    let mut second = std::ptr::null();
    // SAFETY: same controller, as the host calls it when reopening a project.
    assert_eq!(
        unsafe {
            ara2_vst3_plugin_entry_bind(
                entry.as_raw(),
                controller.documentControllerRef.cast(),
                7,
                1,
                1,
                &raw mut second,
            )
        },
        ARA2_VST3_OK
    );
    assert!(
        !second.is_null(),
        "重开工程必须重新拿到非空扩展实例，而不是 null"
    );
    assert_eq!(owner.companion_reset_count(), 1, "必须复位一次 companion");
    assert_eq!(owner.rebind_generation_count(), 1, "必须走重绑路径");

    // SAFETY: the real controller destructor revokes the document.
    unsafe {
        ((*controller.documentControllerInterface)
            .destroyDocumentController
            .unwrap())(controller.documentControllerRef)
    };
    drop(entry);
    drop(owner);
    factory.entry().uninitialize().unwrap();
}
