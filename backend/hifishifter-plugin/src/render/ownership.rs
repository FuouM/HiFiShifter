//! Ownership table from renderer assignment keys to document/region slots; read and written
//! only on the non-real-time model thread.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub(crate) type RegionKey = u64;
pub(crate) type DocumentId = u64;

#[derive(Debug, Eq, PartialEq)]
pub enum OwnershipError {
    InvalidIdentity,
    DuplicateRegion,
    // The next three are produced only by `resolve`, which is test-only for now. They stay
    // because they document the three rejection reasons of batch resolution.
    #[cfg(test)]
    MissingRegion,
    #[cfg(test)]
    CrossDocument,
    #[cfg(test)]
    EmptyAssignment,
}

#[derive(Default)]
pub(crate) struct RegionOwners {
    regions: HashMap<RegionKey, (DocumentId, usize)>,
    /// Times a key of a destroyed document was claimed by a new document in this process.
    /// Test-only: production reports the same fact through the `log::info!` in `register`.
    #[cfg(test)]
    reclaimed: u64,
}

impl RegionOwners {
    /// Registers a region's real model-ref key (not a clip index, which shifts on delete).
    ///
    /// A duplicate key from another document is a reclaim, not an error: host pointer values
    /// are reused. A duplicate within the **same** document is a real conflict and is rejected.
    pub fn register(
        &mut self,
        key: RegionKey,
        document: DocumentId,
        slot: usize,
    ) -> Result<(), OwnershipError> {
        if key == 0 || document == 0 {
            return Err(OwnershipError::InvalidIdentity);
        }
        match self.regions.get(&key).copied() {
            Some((owner, _)) if owner == document => return Err(OwnershipError::DuplicateRegion),
            Some((owner, _)) => {
                // Leftover from a previous document: revoke the old owner, register the new one.
                #[cfg(test)]
                {
                    self.reclaimed = self.reclaimed.saturating_add(1);
                }
                log::info!(
                    "[ara] region key {key} reclaimed by document {document} from dead document \
                     {owner}"
                );
            }
            None => {}
        }
        self.regions.insert(key, (document, slot));
        // No hard cap: this table is the ownership authority, and evicting a live region would
        // turn a normal render into an error. Only the two removal paths bound it; this soft
        // limit just logs a suspected leak.
        const REGION_OWNERS_SOFT_LIMIT: usize = 65_536;
        if self.regions.len() == REGION_OWNERS_SOFT_LIMIT {
            log::warn!(
                "[ara] {REGION_OWNERS_SOFT_LIMIT} regions are registered across all documents;                  if the host is not calling destroyPlaybackRegion this table only grows"
            );
        }
        Ok(())
    }

    pub fn remove(&mut self, key: RegionKey) {
        self.regions.remove(&key);
    }

    pub fn remove_document(&mut self, document: DocumentId) {
        self.regions.retain(|_, (owner, _)| *owner != document);
    }

    /// Resolves a renderer assignment; cross-document, unknown, destroyed or empty
    /// assignments are never defaulted to the full timeline.
    ///
    /// Test-only: production uses `assigned_regions` on the `ExtensionOwner` side. Kept so the
    /// tests still pin the three rejection rules.
    #[cfg(test)]
    pub fn resolve(&self, keys: &[RegionKey]) -> Result<(DocumentId, Vec<usize>), OwnershipError> {
        let first = keys.first().ok_or(OwnershipError::EmptyAssignment)?;
        let (document, _) = self
            .regions
            .get(first)
            .ok_or(OwnershipError::MissingRegion)?;
        let mut slots = Vec::with_capacity(keys.len());
        for key in keys {
            let (owner, slot) = self.regions.get(key).ok_or(OwnershipError::MissingRegion)?;
            if owner != document {
                return Err(OwnershipError::CrossDocument);
            }
            slots.push(*slot);
        }
        Ok((*document, slots))
    }

    /// Owning document of one key (`None` if unregistered or destroyed).
    ///
    /// Per-key lookup lets callers drop only the bad key; whole-batch `resolve` would empty
    /// a batch that still contains a destroyed parent key after a split.
    pub fn owner_of(&self, key: RegionKey) -> Option<DocumentId> {
        self.regions.get(&key).map(|(document, _)| *document)
    }

    /// Keeps only registrations whose owning document is still alive.
    ///
    /// Asks liveness per document: several documents can coexist in one process, so clearing
    /// the whole table would break another open project.
    pub fn retain_alive_documents(&mut self, is_alive: &impl Fn(DocumentId) -> bool) -> usize {
        let before = self.regions.len();
        self.regions.retain(|_, (document, _)| is_alive(*document));
        let removed = before.saturating_sub(self.regions.len());
        if removed > 0 {
            log::info!("[ara] swept {removed} region entrie(s) owned by dead document(s)");
        }
        removed
    }

    #[cfg(test)]
    pub fn reclaimed(&self) -> u64 {
        self.reclaimed
    }
}

/// In-process identity index. Audio thread: must not lock this table; consume the
/// pre-published renderer snapshot instead.
pub(crate) fn region_owners() -> &'static Mutex<RegionOwners> {
    static OWNERS: OnceLock<Mutex<RegionOwners>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(RegionOwners::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments_resolve_only_their_own_document_and_slots() {
        let mut owners = RegionOwners::default();
        owners.register(101, 1, 0).unwrap();
        owners.register(102, 1, 3).unwrap();
        owners.register(202, 2, 0).unwrap();
        assert_eq!(owners.resolve(&[102, 101]).unwrap(), (1, vec![3, 0]));
        assert_eq!(owners.resolve(&[202]).unwrap(), (2, vec![0]));
        assert_eq!(
            owners.resolve(&[101, 202]),
            Err(OwnershipError::CrossDocument)
        );
        assert_eq!(owners.resolve(&[999]), Err(OwnershipError::MissingRegion));
        assert_eq!(owners.resolve(&[]), Err(OwnershipError::EmptyAssignment));
    }

    #[test]
    fn destroying_regions_and_documents_revokes_only_their_keys() {
        let mut owners = RegionOwners::default();
        owners.register(101, 1, 0).unwrap();
        owners.register(102, 1, 1).unwrap();
        owners.register(202, 2, 0).unwrap();
        owners.remove(101);
        assert_eq!(owners.resolve(&[101]), Err(OwnershipError::MissingRegion));
        owners.remove_document(1);
        assert_eq!(owners.resolve(&[102]), Err(OwnershipError::MissingRegion));
        assert_eq!(owners.resolve(&[202]).unwrap(), (2, vec![0]));
    }

    /// Zero identities are rejected; a duplicate **within one document** is rejected and does
    /// not replace the owner. (Cross-document reuse is a reclaim, see the test below.)
    #[test]
    fn duplicate_or_zero_identity_does_not_replace_the_owner() {
        let mut owners = RegionOwners::default();
        assert_eq!(
            owners.register(0, 1, 0),
            Err(OwnershipError::InvalidIdentity)
        );
        assert_eq!(
            owners.register(101, 0, 0),
            Err(OwnershipError::InvalidIdentity)
        );
        owners.register(101, 1, 0).unwrap();
        assert_eq!(
            owners.register(101, 1, 9),
            Err(OwnershipError::DuplicateRegion)
        );
        assert_eq!(owners.resolve(&[101]).unwrap(), (1, vec![0]));
        assert_eq!(owners.reclaimed(), 0);
    }

    /// A key left by a dead document must be claimable by a new one, or the host gets no
    /// region after reopening a project.
    #[test]
    fn a_dead_documents_key_is_reclaimed_rather_than_rejected() {
        let mut owners = RegionOwners::default();
        owners.register(101, 1, 0).unwrap();
        // Document 1 never finished teardown (`remove_document` was not called).
        assert_eq!(owners.register(101, 2, 4), Ok(()));
        assert_eq!(owners.owner_of(101), Some(2));
        assert_eq!(owners.resolve(&[101]).unwrap(), (2, vec![4]));
        assert_eq!(owners.reclaimed(), 1);
    }

    #[test]
    fn the_alive_sweep_keeps_every_live_documents_regions() {
        let mut owners = RegionOwners::default();
        owners.register(101, 1, 0).unwrap();
        owners.register(102, 1, 1).unwrap();
        owners.register(202, 2, 0).unwrap();
        let swept = owners.retain_alive_documents(&|document| document == 2);
        assert_eq!(swept, 2);
        assert_eq!(owners.owner_of(101), None);
        assert_eq!(owners.owner_of(102), None);
        assert_eq!(owners.resolve(&[202]).unwrap(), (2, vec![0]));
    }
}
