//! ARA document archive: hands the plugin's edits to the host's project archive channel.
//!
//! Design notes: docs/backend/hifishifter-plugin/ara/persistence.md

use ara2_bridge::core::{AraError, FilterSelection, RestoreFilter, StoreFilter};
use ara2_bridge::plugin::{PartialPersistence, Persistence};
use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use crate::render::document::DocumentSession;

/// ARA document archive provider bound to one document session.
pub struct ArchivePersistence {
    /// Weak: the document is owned by `ModelHandle` (same as `ExtensionOwner::document`).
    document: Weak<DocumentSession>,
}

impl ArchivePersistence {
    /// Binds a document session.
    pub(crate) fn new(document: &Arc<DocumentSession>) -> Self {
        Self {
            document: Arc::downgrade(document),
        }
    }
}

impl Persistence for ArchivePersistence {
    fn restore_document(&mut self, bytes: &[u8]) -> Result<(), AraError> {
        let Some(document) = self.document.upgrade() else {
            log::warn!("[ara] document archive restore dropped: the document is already gone");
            return Err(AraError::InvalidState(
                "the ARA document was destroyed before its archive could be restored",
            ));
        };
        document.restore_archive(bytes).map_err(|error| {
            // `AraError` needs a `&'static str`: fixed wording here, the detail is logged.
            log::error!("[ara] document archive restore failed: {error}");
            AraError::InvalidState("ARA document archive could not be decoded")
        })?;
        // The only evidence that the host uses the ARA archive channel (not the VST3 component
        // state channel); the limiter only suppresses repeats.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.restored",
            format_args!(
                "[ara] document archive restored: {} byte(s); edits are held until the model \
                 graph is ready",
                bytes.len()
            ),
        );
        Ok(())
    }

    fn store_document(&mut self) -> Result<Vec<u8>, AraError> {
        let Some(document) = self.document.upgrade() else {
            // Document gone: nothing to store. Return an empty payload, not a failure (the
            // host would tell the user the plugin archive failed).
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.archive.teardown",
                format_args!("[ara] document archive requested after teardown; storing empty"),
            );
            return Ok(Vec::new());
        };
        let bytes = document.encode_archive().map_err(|error| {
            log::error!("[ara] document archive store failed: {error}");
            AraError::InvalidState("ARA document archive could not be encoded")
        })?;
        // Same as `restore_document`.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.stored",
            format_args!("[ara] document archive stored: {} byte(s)", bytes.len()),
        );
        Ok(bytes)
    }
}

/// ARA 2 partial archive: stores only the objects selected by the host's filter
/// (`ARAInterface.h:2979-2988`); without it incremental saves would report failure.
impl PartialPersistence for ArchivePersistence {
    fn restore_objects(
        &mut self,
        filter: &FilterSelection<RestoreFilter>,
        bytes: &[u8],
    ) -> Result<(), AraError> {
        let Some(document) = self.document.upgrade() else {
            log::warn!("[ara] partial archive restore dropped: the document is already gone");
            return Err(AraError::InvalidState(
                "the ARA document was destroyed before its partial archive could be restored",
            ));
        };
        let outcome = match filter {
            // Null filter = whole document, same full restore path.
            FilterSelection::All => document.restore_archive(bytes),
            FilterSelection::Selected(filter) => {
                // Remap archive ids to current ids: persistentIDs are unique per document only
                // (`ARAInterface.h:2291-2294`).
                let remap = filter
                    .audio_modifications()
                    .iter()
                    .map(|mapping| {
                        (
                            mapping.archive_id().to_owned(),
                            mapping.current_id().to_owned(),
                        )
                    })
                    .collect::<Vec<_>>();
                document.restore_archive_partial(bytes, &remap)
            }
        };
        outcome.map_err(|error| {
            log::error!("[ara] partial archive restore failed: {error}");
            AraError::InvalidState("ARA partial archive could not be decoded")
        })?;
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.partial-restored",
            format_args!(
                "[ara] partial archive restored: {} byte(s); it is merged by key once the model \
                 graph is ready",
                bytes.len()
            ),
        );
        Ok(())
    }

    fn store_objects(
        &mut self,
        filter: &FilterSelection<StoreFilter>,
    ) -> Result<Vec<u8>, AraError> {
        let Some(document) = self.document.upgrade() else {
            log::info!("[ara] partial archive requested after teardown; storing empty");
            return Ok(Vec::new());
        };
        let (modifications, document_data) = match filter {
            FilterSelection::All => (None, true),
            FilterSelection::Selected(filter) => {
                // Map filter handles back to the plugin's persistentIDs (the authority is keyed
                // by them).
                let ids = filter
                    .audio_modifications()
                    .iter()
                    .filter_map(|handle| {
                        document.modification_id_for_handle(handle.index(), handle.session())
                    })
                    .collect::<BTreeSet<_>>();
                (Some(ids), filter.includes_document_data())
            }
        };
        let bytes = document
            .encode_partial(modifications.as_ref(), document_data)
            .map_err(|error| {
                log::error!("[ara] partial archive store failed: {error}");
                AraError::InvalidState("ARA partial archive could not be encoded")
            })?;
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.archive.partial-stored",
            format_args!(
                "[ara] partial archive stored: {} byte(s); {} modification(s) selected",
                bytes.len(),
                modifications.as_ref().map_or(0, BTreeSet::len)
            ),
        );
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
