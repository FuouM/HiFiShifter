//! Controller-identity-aware ARA entry; reuses the audited C++ shim and companion binding
//! instead of handwriting an ARA COM vtable.
//!
//! Binding logic is not here: it lives in [`hifishifter_plugin::ara::binder::AraBinder`], which
//! the CLAP shell calls too. This file is only the VST3 COM shell around its three callbacks.

use ara2_bridge::companion::vst3::ffi::*;
use ara2_bridge::companion::{CompanionFactory, CompanionRoles};
use ara2_bridge::core::AraError;
use hifishifter_plugin::ara::binder::AraBinder;
use hifishifter_plugin::render::extension::ExtensionOwner;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::Arc;

struct Context {
    binder: AraBinder,
}

/// The single Rust-owned native COM reference; references returned by queries are released by
/// the host.
pub(crate) struct HostEntry {
    interface: NonNull<c_void>,
    /// Lifetime probe of the initial companion binding (tests only). Captured at creation
    /// because the Context belongs to the native shim and a reset replaces the binding object.
    #[cfg(test)]
    probe: Option<ara2_bridge::companion::CompanionLifetimeProbe<'static>>,
}

impl HostEntry {
    /// Makes the native binding callback carry the actual controller, not only two role
    /// parameters.
    pub fn new(
        factory: CompanionFactory<'static>,
        supported_roles: CompanionRoles,
        class_name: &str,
        owner: Arc<ExtensionOwner>,
    ) -> Result<Self, AraError> {
        let binder = AraBinder::new(factory, supported_roles, class_name, owner)?;
        #[cfg(test)]
        let probe = binder.lifetime_probe();
        let context = Box::into_raw(Box::new(Context { binder })).cast();
        let callbacks = Ara2Vst3PluginEntryCallbacks {
            context,
            get_factory: Some(get_factory),
            bind: Some(bind),
            drop: Some(destroy),
        };
        let mut interface = std::ptr::null_mut();
        // SAFETY: on success the shim takes over the context; the final COM release callback
        // frees it exactly once.
        let result = unsafe { ara2_vst3_plugin_entry_create(&callbacks, &raw mut interface) };
        if result != ARA2_VST3_OK {
            // SAFETY: when creation fails the shim has not taken over the context.
            unsafe { drop(Box::from_raw(context.cast::<Context>())) };
            return Err(AraError::Peer("native entry creation failed"));
        }
        Ok(Self {
            interface: NonNull::new(interface).ok_or(AraError::Abi("null native entry"))?,
            #[cfg(test)]
            probe,
        })
    }
    /// Lifetime probe of the initial companion binding (tests).
    #[cfg(test)]
    pub(crate) fn lifetime_probe(
        &self,
    ) -> Option<&ara2_bridge::companion::CompanionLifetimeProbe<'static>> {
        self.probe.as_ref()
    }
    pub fn as_raw(&self) -> *mut c_void {
        self.interface.as_ptr()
    }
    pub fn query_interface(&self, kind: Ara2Vst3InterfaceKind) -> Result<*mut c_void, AraError> {
        let mut output = std::ptr::null_mut();
        // SAFETY: this adapter keeps the native owning reference until the synchronous query ends.
        if unsafe { ara2_vst3_query_interface(self.as_raw(), kind, &raw mut output) }
            != ARA2_VST3_OK
            || output.is_null()
        {
            return Err(AraError::Peer("native entry query failed"));
        }
        Ok(output)
    }
}
impl Drop for HostEntry {
    fn drop(&mut self) {
        let mut remaining = 0;
        // SAFETY: consumes this adapter's only owning COM reference; other host references are
        // unaffected.
        unsafe { ara2_vst3_release(self.as_raw(), &raw mut remaining) };
    }
}

unsafe extern "C" fn get_factory(context: *mut c_void) -> *const c_void {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the native object keeps the Context until the final release.
        let context = unsafe { &*context.cast::<Context>() };
        context.binder.factory_raw()
    }))
    .unwrap_or(std::ptr::null())
}

unsafe extern "C" fn bind(
    context: *mut c_void,
    controller: *mut c_void,
    known: i32,
    assigned: i32,
) -> *const c_void {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the shim retains the Context; the host provides a complete instance record per
        // the ARA/VST3 contract.
        let context = unsafe { &*context.cast::<Context>() };
        context.binder.bind(controller, known, assigned)
    }))
    .unwrap_or(std::ptr::null())
}

unsafe extern "C" fn destroy(context: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the native shim calls this once, at the final owning COM release.
        unsafe { drop(Box::from_raw(context.cast::<Context>())) };
    }));
}
