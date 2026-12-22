//! Format-independent ARA instance binding shared by VST3 and CLAP.
//!
//! Design notes: docs/backend/hifishifter-plugin/ara/binder.md

use crate::render::{document::DocumentSession, extension::ExtensionOwner};
use ara2_bridge::companion::{
    CompanionControllerBinding, CompanionFactory, CompanionProcessorBinding, CompanionRoles,
};
use ara2_bridge::core::AraError;
use ara2_bridge::plugin::ExtensionRoles;
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

/// Resettable container for the processor-level companion binding, created lazily on the
/// first `bind` so it captures the host's real model thread.
pub struct CompanionSlot {
    factory: CompanionFactory<'static>,
    supported_roles: CompanionRoles,
    binding: Mutex<Option<CompanionProcessorBinding<'static>>>,
}

impl CompanionSlot {
    pub fn new(
        factory: CompanionFactory<'static>,
        supported_roles: CompanionRoles,
    ) -> Result<Self, AraError> {
        Ok(Self {
            factory,
            supported_roles,
            binding: Mutex::new(None),
        })
    }

    fn bind(
        &self,
        controller: *mut c_void,
        known_roles: CompanionRoles,
        assigned_roles: CompanionRoles,
    ) -> Result<CompanionControllerBinding<'static>, AraError> {
        let mut slot = self.binding.lock_or_recover();
        if slot.is_none() {
            *slot = Some(CompanionProcessorBinding::new(
                [self.factory.clone()],
                self.supported_roles,
            )?);
        }
        let binding = slot.as_ref().expect("companion binding was just created");
        // SAFETY: the caller guarantees `controller` is a live reference from this processor's
        // factory.
        unsafe { binding.bind(controller.cast(), known_roles, assigned_roles) }
    }

    /// Drops the current binding; the next `bind` rebuilds it on the new thread.
    ///
    /// Factory and roles stay unchanged: reopening a project swaps the document, not the product.
    fn reset(&self) {
        *self.binding.lock_or_recover() = None;
    }

    /// `get_factory` callback: the factory pointer is process-stable and independent of the
    /// current binding.
    pub fn factory_raw(&self) -> *const c_void {
        self.factory.as_raw().cast()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lifetime_probe(
        &self,
    ) -> Option<ara2_bridge::companion::CompanionLifetimeProbe<'static>> {
        let mut slot = self.binding.lock_or_recover();
        if slot.is_none() {
            *slot =
                CompanionProcessorBinding::new([self.factory.clone()], self.supported_roles).ok();
        }
        slot.as_ref().map(|binding| binding.lifetime_probe())
    }
}

/// ARA binder of one plugin instance: companion slot plus extension ownership.
///
/// Format-independent: both shells hold it and only the callback signatures differ.
pub struct AraBinder {
    companion: CompanionSlot,
    owner: Arc<ExtensionOwner>,
}

impl AraBinder {
    /// Creates the binder.
    ///
    /// `class_name` pairs the main factory with the audio processor: VST3 uses the processor
    /// class `PClassInfo.name`, CLAP the descriptor plugin ID. A mismatch means the association
    /// is not ours and is rejected on the spot.
    pub fn new(
        factory: CompanionFactory<'static>,
        supported_roles: CompanionRoles,
        class_name: &str,
        owner: Arc<ExtensionOwner>,
    ) -> Result<Self, AraError> {
        let companion = CompanionSlot::new(factory, supported_roles)?;
        if companion.factory.id() != class_name {
            return Err(AraError::InvalidArgument("unknown factory association"));
        }
        Ok(Self { companion, owner })
    }

    pub fn factory_raw(&self) -> *const c_void {
        self.companion.factory_raw()
    }

    pub fn owner(&self) -> &Arc<ExtensionOwner> {
        &self.owner
    }

    /// Binds to a document controller; returns the `ARAPlugInExtensionInstance` the host keeps.
    ///
    /// Every failure returns null and leaves a log line; a silent null leaves the next person
    /// to debug a host crash in its own code.
    pub fn bind(&self, controller: *mut c_void, known: i32, assigned: i32) -> *const c_void {
        if controller.is_null() {
            log::error!("[ara] bindDocumentToExtension called with a null controller reference");
            return std::ptr::null();
        }
        let Some(known_roles) = CompanionRoles::from_bits(known) else {
            log::error!("[ara] bind rejected: unknown known-roles bits {known:#x}");
            return std::ptr::null();
        };
        let Some(assigned_roles) = CompanionRoles::from_bits(assigned) else {
            log::error!("[ara] bind rejected: unknown assigned-roles bits {assigned:#x}");
            return std::ptr::null();
        };
        // The argument is an opaque ARADocumentControllerRef in both ARAVST3.h and ARACLAP.h;
        // never dereference it.
        let Some(document) = DocumentSession::lookup(controller as usize) else {
            // Log the live keys: a missing controller is create failure, lost initialize state
            // or a foreign ref, and the log must tell them apart.
            log::error!(
                "[ara] bind target controller key={:#x} is not a live document; live keys={:?}; \
                 bound_once={} has_binding={} closed={}",
                controller as usize,
                DocumentSession::live_controller_keys(),
                self.owner.was_bound_before(),
                self.owner.has_binding(),
                self.owner.is_closed()
            );
            return std::ptr::null();
        };
        let Some(generation) = *document.generation.lock_or_recover() else {
            log::error!(
                "[ara] bind rejected: document {} has no negotiated ARA generation \
                 (createDocumentController did not complete)",
                document.id
            );
            return std::ptr::null();
        };
        // Info level: a normal lifecycle reading (one line per bind), not an anomaly.
        log::info!(
            "[ara] bind request: document={} controller={:#x} owner_bound_document={:?} \
             closed={} has_binding={}",
            document.id,
            controller as usize,
            self.owner.bound_document_id(),
            self.owner.is_closed(),
            self.owner.has_binding()
        );
        // SAFETY: `lookup` confirmed a live document of this product; the guard is revoked on
        // the actual document close.
        //
        // Retry loop: the companion's `bound` flag is one-shot but the processor outlives a
        // project, so a reopened project is rejected with "already bound" and the whole
        // companion binding must be replaced. At most two attempts: one normal, one after reset.
        let mut attempt = 0;
        let companion = loop {
            match self.companion.bind(controller, known_roles, assigned_roles) {
                Ok(companion) => break companion,
                Err(AraError::InvalidState("companion processor is already bound")) => {
                    // First priority: this instance is still bound to the same document (host
                    // repeated bindDocumentToExtension). Reuse idempotently only when the
                    // document identity matches; handing an old document's pointer to a new
                    // one would starve the new document of renderer assignments.
                    if let Some(raw) = self.owner.existing_binding_raw_for(document.id) {
                        log::warn!(
                            "[ara] duplicate bindDocumentToExtension for the same live document {}; \
                             reusing the existing extension instance",
                            document.id
                        );
                        return raw.cast();
                    }
                    // Here the binding belongs to another document or was closed by
                    // `document_closed()`. A never-bound instance hitting "already bound" is a
                    // real anomaly and must not be reset (that would mask the truth).
                    if !self.owner.was_bound_before() && !self.owner.has_binding() {
                        log::error!(
                            "[ara] companion reports already bound but this instance never \
                             bound; refusing to reset a binding we do not own"
                        );
                        return std::ptr::null();
                    }
                    if attempt > 0 {
                        log::error!(
                            "[ara] companion still reports already bound after a reset; \
                             handing the host a null extension instance"
                        );
                        return std::ptr::null();
                    }
                    attempt += 1;
                    // Reset is safe: the old `CompanionControllerBinding` is still held by the
                    // owner's `binding` / retired list and owns an `Arc<BindingState>`.
                    self.companion.reset();
                    self.owner.note_companion_reset();
                    log::info!(
                        "[ara] reset the one-shot companion binding so document {} can bind \
                         (previous document {:?}, closed={})",
                        document.id,
                        self.owner.bound_document_id(),
                        self.owner.is_closed()
                    );
                }
                Err(error) => {
                    log::error!("[ara] companion bind failed: {error}");
                    return std::ptr::null();
                }
            }
        };
        let playback = if assigned & CompanionRoles::PLAYBACK_RENDERER.bits() != 0 {
            "assigned"
        } else {
            "NOT assigned"
        };
        log::info!(
            "[ara] bind document={} roles known={} assigned={} (playback {playback})",
            document.id,
            role_names(known),
            role_names(assigned)
        );
        let document_id = document.id;
        match self.owner.bind_to_document(
            document,
            generation,
            ExtensionRoles::from_bits_truncate(known),
            ExtensionRoles::from_bits_truncate(assigned),
            Some(companion),
        ) {
            Ok(raw) => {
                // Log the interface list: ARA requires an interface for every host-assigned
                // role, and a missing one crashes inside the host later.
                //
                // SAFETY: the record is owned by the owner until instance teardown and valid for
                // this call; the packed struct is copied out whole before reading fields
                // (referencing a packed field is UB).
                let instance = unsafe { raw.read_unaligned() };
                log::info!(
                    "[ara] extension instance: playback={} editor={} view={}",
                    !instance.playbackRendererInterface.is_null(),
                    !instance.editorRendererInterface.is_null(),
                    !instance.editorViewInterface.is_null()
                );
                raw.cast()
            }
            Err(error) => {
                log::error!(
                    "[ara] binding this instance to document {document_id} failed: {error}; \
                     handing the host a null extension instance"
                );
                std::ptr::null()
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lifetime_probe(
        &self,
    ) -> Option<ara2_bridge::companion::CompanionLifetimeProbe<'static>> {
        self.companion.lifetime_probe()
    }
}

/// Expands ARA role bits into names for the bind log.
///
/// Unknown bits never reach here: `CompanionRoles::from_bits` returns `None` for them and the
/// caller has already returned.
pub fn role_names(roles: i32) -> String {
    let mut names = Vec::new();
    if roles & CompanionRoles::PLAYBACK_RENDERER.bits() != 0 {
        names.push("playback");
    }
    if roles & CompanionRoles::EDITOR_RENDERER.bits() != 0 {
        names.push("editor");
    }
    if roles & CompanionRoles::EDITOR_VIEW.bits() != 0 {
        names.push("view");
    }
    format!("[{}]", names.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_named_so_the_missing_one_is_visible() {
        assert_eq!(role_names(0), "[]");
        assert_eq!(
            role_names(CompanionRoles::PLAYBACK_RENDERER.bits()),
            "[playback]"
        );
        assert_eq!(
            role_names(CompanionRoles::all().bits()),
            "[playback,editor,view]"
        );
        assert_eq!(
            role_names(CompanionRoles::EDITOR_RENDERER.bits() | CompanionRoles::EDITOR_VIEW.bits()),
            "[editor,view]"
        );
    }
}
