//! The single conversion between clip id and host MIDI target.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/midi_target_registry.md

use super::midi_workspace::HostMidiTarget;
use std::collections::BTreeMap;

/// Fixed clip id prefix in non-ARA (Capture) shapes.
pub(crate) const HOST_ITEM_PREFIX: &str = "host-item-";

/// Host item GUID -> clip id.
pub(crate) fn clip_id_for_item(item_guid: &str) -> String {
    format!("{HOST_ITEM_PREFIX}{item_guid}")
}

/// Strips the presentation namespace prefix, keeping `host-item-{guid}`. Ids that are not host
/// MIDI items (e.g. ARA `ara-item-{guid}`) are returned unchanged and simply miss the table.
pub(crate) fn bare_clip_id(clip_id: &str) -> &str {
    match clip_id.rfind(HOST_ITEM_PREFIX) {
        Some(index) => &clip_id[index..],
        None => clip_id,
    }
}

/// Resolution failure of the target table. A single variant ("not found") carrying a
/// **protocol code**, so the frontend maps it to `midi_fail_*` text instead of showing host text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MidiTargetError {
    TargetNotFound,
}

impl MidiTargetError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::TargetNotFound => "target_not_found",
        }
    }
}

impl std::fmt::Display for MidiTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for MidiTargetError {}

/// Resolves a clip identity in the target table (bare and namespaced ids both accepted).
pub(crate) fn resolve<'a>(
    targets: &'a BTreeMap<String, HostMidiTarget>,
    clip_id: &str,
) -> Result<&'a HostMidiTarget, MidiTargetError> {
    targets
        .get(bare_clip_id(clip_id))
        .ok_or(MidiTargetError::TargetNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bare and namespaced ids must land on the **same key**.
    #[test]
    fn both_id_shapes_resolve_to_the_same_key() {
        assert_eq!(bare_clip_id("host-item-{A}"), "host-item-{A}");
        assert_eq!(bare_clip_id("hfs-ui-4242-7-host-item-{A}"), "host-item-{A}");
    }

    /// When the namespace **also** contains `host-item-`, the identity is still the last segment.
    #[test]
    fn a_namespace_that_mentions_the_prefix_does_not_steal_the_identity() {
        assert_eq!(bare_clip_id("host-item-old-host-item-{B}"), "host-item-{B}");
    }

    /// Non-host-MIDI ids are returned unchanged (a table miss means "not in this workspace").
    #[test]
    fn an_ara_id_is_not_a_capture_id() {
        assert_eq!(bare_clip_id("ara-item-{C}"), "ara-item-{C}");
    }

    /// A missing id must yield a **protocol code**, not a vague "failure".
    #[test]
    fn an_unknown_id_is_target_not_found() {
        let targets: BTreeMap<String, HostMidiTarget> = BTreeMap::new();
        let Err(error) = resolve(&targets, "hfs-ui-1-2-host-item-{D}") else {
            panic!("未知 id 必须失败");
        };
        assert_eq!(error, MidiTargetError::TargetNotFound);
        assert_eq!(error.code(), "target_not_found");
        assert_eq!(error.to_string(), "target_not_found");
    }
}
