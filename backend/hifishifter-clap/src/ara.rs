//! ARA hookup of CLAP: an entry-level factory table plus an instance-level extension.
//!
//! Only the ABI adaptation lives here; binding logic is the shared `AraBinder`. Only ARACLAP.h
//! IDs are answered, never REAPER's private draft ID (it crashes REAPER).
//!
//! Design notes: docs/backend/hifishifter-clap/ara.md

use crate::abi::clap_plugin_t;
use ara2_bridge::companion::clap::sys::{ClapAraPluginExtension, ClapPlugin};
/// The four extension IDs pinned by ARACLAP.h (stable + draft compatible); the single public
/// copy, compared directly by tests.
pub use ara2_bridge::companion::clap::sys::{
    CLAP_EXT_ARA_FACTORY, CLAP_EXT_ARA_FACTORY_COMPAT, CLAP_EXT_ARA_PLUGIN_EXTENSION,
    CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT,
};

/// 2022 private draft instance-extension ID used by REAPER. Never answered (it crashes REAPER);
/// kept only so `the_reaper_legacy_id_is_never_answered` can pin that.
pub const CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY: &str =
    "com.celemony.ara.plugin_extension.draft/1";
use ara2_bridge::companion::clap::ClapAraEntry;
use ara2_bridge::companion::CompanionRoles;
use ara2_bridge::sys::{
    ARADocumentControllerRef, ARAFactory, ARAPlugInExtensionInstance, ARAPlugInInstanceRoleFlags,
};
use hifishifter_plugin::ara::binder::AraBinder;
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

/// Registers one ARA handshake in the shared diagnostics layer (the single reading; the fact is
/// format independent).
fn note_ara_handshake(id: &str) {
    hifishifter_plugin::diagnostics::note_ara_factory_queried();
    log::warn!("[clap][ara] ARA handshake started via extension id={id}");
}

/// Entry-level ARA factory table; built once per process (the factory leaks until process
/// exit). A failure is cached too, so repeated host queries do not retry and flood the log.
fn ara_entry() -> Option<&'static ClapAraEntry<'static>> {
    static ENTRY: OnceLock<Option<ClapAraEntry<'static>>> = OnceLock::new();
    ENTRY
        .get_or_init(|| {
            let Some(runtime) = hifishifter_plugin::runtime::runtime() else {
                log::warn!("[clap][ara] runtime unavailable; the entry publishes no ARA factory");
                return None;
            };
            let association = match runtime.companion_for(crate::abi::PLUGIN_ID_STR) {
                Ok(association) => association,
                Err(error) => {
                    log::error!("[clap][ara] companion association failed: {error}");
                    return None;
                }
            };
            match ClapAraEntry::new([association]) {
                Ok(entry) => {
                    log::warn!(
                        "[clap][ara] entry publishes {} ARA association(s) for {}",
                        entry.factory_count(),
                        crate::abi::PLUGIN_ID_STR
                    );
                    Some(entry)
                }
                Err(error) => {
                    log::error!("[clap][ara] ARA factory table rejected: {error}");
                    None
                }
            }
        })
        .as_ref()
}

/// ARA branch of the entry-level `get_factory`: recognises only the factory extension IDs.
///
/// Returns null when there is no ARA factory (the runtime could not build one), so the host
/// treats the plugin as an ordinary CLAP effect; it must **never** return a table without a
/// document controller, since the host would call its callbacks by the ARA contract.
pub fn entry_extension(id: &str) -> *const c_void {
    if !matches!(id, CLAP_EXT_ARA_FACTORY | CLAP_EXT_ARA_FACTORY_COMPAT) {
        return std::ptr::null();
    }
    // The host discovers by the finalised ARA SDK 2.3 protocol; record that it asked whether or
    // not the factory was built, for the capability report.
    note_ara_handshake(id);
    ara_entry().map_or(std::ptr::null(), |entry| entry.extension(id))
}

/// Instance-level extension table. Callbacks are instance independent; state comes from
/// `plugin->plugin_data`.
static PLUGIN_EXT: ClapAraPluginExtension = ClapAraPluginExtension {
    get_factory: Some(ara_get_factory),
    bind_to_document_controller: Some(ara_bind),
};

/// This instance's binder; `None` when ARA is not wired (runtime unavailable).
fn binder_for(plugin: *const clap_plugin_t) -> Option<&'static Arc<AraBinder>> {
    // SAFETY: the caller passes a live plugin record per the CLAP contract; `instance` checks
    // for null itself.
    unsafe { crate::instance(plugin) }.and_then(|instance| instance.ara.as_ref())
}

unsafe extern "C" fn ara_get_factory(plugin: *const ClapPlugin) -> *const ARAFactory {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        let Some(binder) = binder_for(plugin.cast()) else {
            return std::ptr::null();
        };
        binder.factory_raw().cast()
    })
}

unsafe extern "C" fn ara_bind(
    plugin: *const ClapPlugin,
    controller: ARADocumentControllerRef,
    known: ARAPlugInInstanceRoleFlags,
    assigned: ARAPlugInInstanceRoleFlags,
) -> *const ARAPlugInExtensionInstance {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        let Some(binder) = binder_for(plugin.cast()) else {
            log::error!("[clap][ara] bind request on an instance without an ARA binder");
            return std::ptr::null();
        };
        binder.bind(controller.cast(), known, assigned).cast()
    })
}

/// Instance-level ARA extension query: only the two ARACLAP.h IDs (stable and draft/2 compat)
/// are answered; REAPER's private draft ID is explicitly excluded (see the docs page).
pub fn get_extension(plugin: *const clap_plugin_t, id: &str) -> *const c_void {
    // Log the query itself: "host never asked" and "asked but refused" look alike in the field.
    // The criterion is the ID prefix only, never the host name.
    if id.starts_with("com.celemony.") || id.starts_with("org.ara-audio.") {
        log::info!("[clap][ara] instance extension query id={id}");
    }
    if !matches!(
        id,
        CLAP_EXT_ARA_PLUGIN_EXTENSION | CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT
    ) {
        return std::ptr::null();
    }
    if binder_for(plugin).is_none() {
        return std::ptr::null();
    }
    note_ara_handshake(id);
    std::ptr::from_ref(&PLUGIN_EXT).cast()
}

/// Connects this instance's ARA binder at `plugin->init`.
///
/// Only the binder is built here; the companion binding object must be built lazily on the
/// thread that really binds (see `CompanionSlot`).
/// # Safety
/// `plugin` must be a not yet destroyed plugin record passed by the host per the CLAP contract.
pub unsafe fn attach(plugin: *const clap_plugin_t) {
    if plugin.is_null() {
        return;
    }
    // SAFETY: only called from plugin_init; the instance is still owned by the host.
    let instance = unsafe { crate::instance_mut(plugin) };
    if instance.ara.is_some() {
        return;
    }
    // Temporary probe, same as VST3's `queryInterface`: HIFISHIFTER_NO_ARA=1 exposes no ARA
    // interface, to tell whether "opening the FX window freezes" comes from the ARA side.
    if std::env::var("HIFISHIFTER_NO_ARA").is_ok_and(|value| value.trim() == "1") {
        log::warn!(
            "[clap][ara] ARA disabled by HIFISHIFTER_NO_ARA; this instance stays capture-only"
        );
        return;
    }
    let Some(runtime) = hifishifter_plugin::runtime::runtime() else {
        log::warn!("[clap][ara] runtime unavailable; this instance stays capture-only");
        return;
    };
    let association = match runtime.companion_for(crate::abi::PLUGIN_ID_STR) {
        Ok(association) => association,
        Err(error) => {
            log::error!("[clap][ara] companion association failed: {error}");
            return;
        }
    };
    // Reuse the instance's extension ownership: document binding, renderer allocation and the
    // editor session all hang on the same one.
    let owner = Arc::clone(&instance.owner);
    match AraBinder::new(
        association,
        CompanionRoles::all(),
        crate::abi::PLUGIN_ID_STR,
        owner,
    ) {
        Ok(binder) => {
            instance.ara = Some(Arc::new(binder));
            log::warn!("[clap][ara] instance bound to the shared ARA binder");
        }
        Err(error) => log::error!("[clap][ara] ARA binder rejected: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shared `AraBinder` (the VST3 one, not a copy) must be nameable from the CLAP shell.
    #[test]
    fn the_shared_ara_binder_is_reachable_from_the_clap_shell() {
        let binder: Option<Arc<AraBinder>> = None;
        assert!(binder.is_none());
    }
    #[test]
    fn the_factory_id_is_format_suffixed() {
        assert_eq!(crate::entry::ARA_FACTORY_ID, "com.hifishifter.ara.clap");
    }
    /// An instance without ARA must return null, not a fake interface table.
    #[test]
    fn an_unwired_instance_extension_returns_null_instead_of_a_fake_interface() {
        assert!(get_extension(std::ptr::null(), CLAP_EXT_ARA_PLUGIN_EXTENSION).is_null());
        assert!(get_extension(std::ptr::null(), "clap.state").is_null());
    }

    /// **Invariant: REAPER's private draft ID never gets the ARA extension.** Answering it
    /// crashes REAPER 7.85 when the timeline holds audio items (see the docs page).
    #[test]
    fn the_reaper_legacy_id_is_never_answered() {
        assert_eq!(
            CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY,
            "com.celemony.ara.plugin_extension.draft/1"
        );
        assert_ne!(
            CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY, CLAP_EXT_ARA_PLUGIN_EXTENSION,
            "旧草案 ID 与 ARA SDK 2.3 稳定 ID 是两个不同的字符串"
        );
        // Even without an ARA binding the ID must not enter the answer branch just because null
        // is returned anyway: same result, but the reason must be unique.
        assert!(get_extension(
            std::ptr::null(),
            CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY
        )
        .is_null());
    }
    /// The entry answers only ARA factory IDs; other IDs never get the factory table.
    #[test]
    fn the_entry_only_answers_the_ara_factory_ids() {
        assert!(entry_extension("clap.plugin-factory").is_null());
        assert!(entry_extension(CLAP_EXT_ARA_PLUGIN_EXTENSION).is_null());
    }
}
