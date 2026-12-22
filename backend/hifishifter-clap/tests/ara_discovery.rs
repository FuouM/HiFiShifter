//! Criteria of the ARA-over-CLAP discovery table: IDs, layout, pairing key and real entry
//! behaviour. REAPER's private draft ID is a reverse criterion: it must be refused.
//!
//! Design notes: docs/backend/hifishifter-clap/tests/ara_discovery.md

use ara2_bridge_companion::clap::sys::{
    CLAP_EXT_ARA_FACTORY, CLAP_EXT_ARA_FACTORY_COMPAT, CLAP_EXT_ARA_PLUGIN_EXTENSION,
    CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT, CLAP_PLUGIN_FEATURE_ARA_SUPPORTED,
};
use ara2_bridge_companion::clap::{ClapAraEntry, ClapAraHostFactory};
use ara2_bridge_companion::{CompanionFactory, CompanionRoles};
use ara2_bridge_sys::ARAFactory;
use hifishifter_clap::ara as ours;
use std::mem::size_of;

/// Minimal factory shaped like upstream `tests/binding.rs`: this test only checks IDs and the table
/// layout and consumes no ARA callback, so leaving the callbacks empty is safe.
fn factory_fixture() -> Box<ARAFactory> {
    Box::new(ARAFactory {
        structSize: size_of::<ARAFactory>(),
        ..unsafe { std::mem::zeroed() }
    })
}

#[test]
fn the_four_ara_extension_ids_match_the_pinned_companion() {
    assert_eq!(ours::CLAP_EXT_ARA_FACTORY, CLAP_EXT_ARA_FACTORY);
    assert_eq!(
        ours::CLAP_EXT_ARA_FACTORY_COMPAT,
        CLAP_EXT_ARA_FACTORY_COMPAT
    );
    assert_eq!(
        ours::CLAP_EXT_ARA_PLUGIN_EXTENSION,
        CLAP_EXT_ARA_PLUGIN_EXTENSION
    );
    assert_eq!(
        ours::CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT,
        CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT
    );
    assert_eq!(CLAP_PLUGIN_FEATURE_ARA_SUPPORTED, "ara:supported");
}

/// REAPER's old draft ID is not any constant of ARACLAP.h and **must not** be answered.
#[test]
fn the_reaper_legacy_id_is_a_distinct_and_rejected_constant() {
    assert_eq!(
        ours::CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY,
        "com.celemony.ara.plugin_extension.draft/1"
    );
    assert_ne!(
        ours::CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY,
        CLAP_EXT_ARA_PLUGIN_EXTENSION
    );
    assert_ne!(
        ours::CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY,
        CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT
    );
    // Answering it would bring REAPER's null-pointer defect to the user; this is the gate.
    assert!(
        ours::get_extension(
            std::ptr::null(),
            ours::CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY
        )
        .is_null(),
        "the REAPER private draft ID must never be answered"
    );
}

#[test]
fn a_real_clap_ara_entry_exposes_one_stable_factory_association() {
    let factory = factory_fixture();
    // SAFETY: the boxed factory stays at a stable address for the whole test.
    let companion =
        unsafe { CompanionFactory::from_raw(hifishifter_clap::abi::PLUGIN_ID_STR, &factory) }
            .expect("the CLAP descriptor ID must be a valid companion association ID");
    let entry = ClapAraEntry::new([companion]).expect("one association is valid");
    assert_eq!(entry.factory_count(), 1);
    assert!(entry.supports_factory_id(CLAP_EXT_ARA_FACTORY));
    assert!(entry.supports_factory_id(CLAP_EXT_ARA_FACTORY_COMPAT));
    assert!(!entry.supports_factory_id("clap.state"));
    assert!(!entry.extension(CLAP_EXT_ARA_FACTORY).is_null());
    assert!(entry.extension("clap.state").is_null());

    // Host-side view: read the factory count and descriptor ID back from the real table and verify
    // get_plugin_id equals the descriptor byte for byte (the ARA-over-CLAP pairing key).
    let raw = entry.as_raw();
    let host = unsafe { ClapAraHostFactory::discover(raw) }.expect("discover");
    assert_eq!(host.factory_count(), 1);
    let association = host.factory(0).expect("factory 0");
    assert_eq!(
        association.plugin_id(),
        hifishifter_clap::abi::PLUGIN_ID_STR
    );
    assert_eq!(association.ara_factory(), &*factory as *const ARAFactory);
}

#[test]
fn an_instance_without_a_binder_returns_null_for_every_ara_query() {
    for id in [
        CLAP_EXT_ARA_FACTORY,
        CLAP_EXT_ARA_FACTORY_COMPAT,
        CLAP_EXT_ARA_PLUGIN_EXTENSION,
        CLAP_EXT_ARA_PLUGIN_EXTENSION_COMPAT,
    ] {
        assert!(
            ours::get_extension(std::ptr::null(), id).is_null(),
            "an instance without an ARA binder must not expose {id}"
        );
    }
    // The role set only confirms the companion's CLAP channel works; it is not a capability claim.
    assert!(CompanionRoles::all().contains(CompanionRoles::PLAYBACK_RENDERER));
}

/// **Entry-level pairing key**: a factory extension ID must give a table, every other ID null;
/// `get_plugin_id` of the table must equal the descriptor byte for byte.
#[test]
fn the_entry_publishes_the_ara_factory_under_the_clap_descriptor_id() {
    let table = ours::entry_extension(CLAP_EXT_ARA_FACTORY);
    assert!(!table.is_null(), "the ARA factory table must be published");
    let host = unsafe { ClapAraHostFactory::discover(table.cast()) }.expect("discover");
    assert_eq!(host.factory_count(), 1);
    let association = host.factory(0).expect("factory 0");
    assert_eq!(
        association.plugin_id(),
        hifishifter_clap::abi::PLUGIN_ID_STR
    );
    assert!(!association.ara_factory().is_null());
    assert!(ours::entry_extension("clap.plugin-factory").is_null());
    assert!(ours::entry_extension(CLAP_EXT_ARA_PLUGIN_EXTENSION).is_null());
}
