//! Plugin-private track parameter groups: relations are stored by real track GUID; REAPER
//! folders, routing and track order are never read or written.
use super::param_curves::{editable_parameter_curves, pad, set_curve};
use hifishifter_kernel::state::{TimelineState, TrackParamsState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct TrackGroups {
    pub nodes: BTreeMap<String, GroupNode>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct GroupNode {
    pub parent: Option<String>,
    pub order: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algo: Option<hifishifter_kernel::state::PitchAnalysisAlgo>,
}
impl TrackGroups {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    /// State must be bounded, have real GUID shape and no cycle; tracks absent from the current
    /// window are not created out of thin air.
    pub fn validate(&self) -> Result<(), String> {
        if self.nodes.len() > 10000 {
            return Err("private track group budget exceeded".into());
        }
        for (guid, node) in &self.nodes {
            if guid.len() != 38
                || !guid.starts_with('{')
                || !guid.ends_with('}')
                || !(0..=10000).contains(&node.order)
            {
                return Err("invalid private track group identity/order".into());
            }
            if node.algo.as_ref().is_some_and(|algo| {
                matches!(
                    algo,
                    hifishifter_kernel::state::PitchAnalysisAlgo::Unknown
                        | hifishifter_kernel::state::PitchAnalysisAlgo::VocalShifterVslib
                )
            }) {
                return Err("unsupported private track group algorithm".into());
            }
            let mut visited = BTreeSet::new();
            let mut cursor = Some(guid.as_str());
            while let Some(id) = cursor {
                if !visited.insert(id) {
                    return Err("private track group cycle".into());
                }
                cursor = self
                    .nodes
                    .get(id)
                    .ok_or("private track group parent missing")?
                    .parent
                    .as_deref();
            }
        }
        Ok(())
    }
    /// New tracks are always roots; only relations the user stored in this plugin apply, and a
    /// missing parent shows as root.
    ///
    /// # Host folder arbitration
    /// `host_folder_children` is the set of track ids whose parent comes from the REAPER folder
    /// structure (recorded by `present_host_inventory`). The host folder is authoritative: private
    /// groups must not rewrite those edges, or one project would show two parent/child
    /// structures. Private groups fill the other tracks; the criterion is whether the host gave
    /// the edge, not whether the host presented the track.
    pub fn apply(
        &self,
        timeline: &mut TimelineState,
        aliases: &BTreeMap<String, String>,
        host_folder_children: &BTreeSet<String>,
    ) {
        let ids = timeline
            .tracks
            .iter()
            .map(|track| track.id.clone())
            .collect::<BTreeSet<_>>();
        for track in &mut timeline.tracks {
            let host_owns_parent = host_folder_children.contains(&track.id);
            let node = aliases
                .iter()
                .find(|(_, id)| **id == track.id)
                .and_then(|(guid, _)| self.nodes.get(guid));
            let private_parent = node
                .and_then(|node| node.parent.as_ref())
                .and_then(|guid| aliases.get(guid))
                .filter(|id| ids.contains(*id))
                .cloned();
            if host_owns_parent {
                // Keep the edge written by `present_host_inventory`.
                if private_parent.is_some() && private_parent != track.parent_id {
                    // Log the conflict: a silent choice makes "why is this track not in my
                    // group" undiagnosable.
                    crate::log_line(&format!(
                        "[track-groups] host folder edge wins for track {}",
                        track.id
                    ));
                }
            } else {
                track.parent_id = private_parent;
            }
            if let Some(node) = node {
                // For host-covered tracks the order is also the host's (order inside the folder);
                // other tracks can still be ordered in this plugin.
                if !host_owns_parent {
                    track.order = node.order;
                }
                if let Some(compose) = node.compose {
                    track.compose_enabled = compose;
                }
                if let Some(algo) = &node.algo {
                    track.pitch_analysis_algo = algo.clone();
                }
            }
        }
        timeline.tracks.sort_by_key(|track| track.order);
    }
    /// Compose algorithm/switch follow the group root while the physical track root and renderer
    /// ownership are kept; the folder does not become mix routing.
    pub fn processing_settings(
        &self,
        timeline: &mut TimelineState,
        aliases: &BTreeMap<String, String>,
        host_folder_children: &BTreeSet<String>,
    ) {
        let mut grouped = timeline.clone();
        self.apply(&mut grouped, aliases, host_folder_children);
        for track in &mut timeline.tracks {
            if let Some(root) = grouped
                .resolve_root_track_id(&track.id)
                .and_then(|id| grouped.tracks.iter().find(|track| track.id == id))
            {
                track.compose_enabled = root.compose_enabled;
                track.pitch_analysis_algo = root.pitch_analysis_algo.clone();
            }
        }
    }
    /// Captures GUID relations from the original App drag result; names and session ordinals are
    /// never used for cold-restore association.
    pub fn capture(
        timeline: &TimelineState,
        aliases: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let by_id = aliases
            .iter()
            .map(|(guid, id)| (id.as_str(), guid.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut groups = Self::default();
        for track in &timeline.tracks {
            let guid = by_id
                .get(track.id.as_str())
                .ok_or("track group requires verified host track GUID")?;
            let parent = track
                .parent_id
                .as_deref()
                .map(|id| {
                    by_id
                        .get(id)
                        .cloned()
                        .ok_or("unknown private track group parent")
                })
                .transpose()?;
            groups.nodes.insert(
                guid.clone(),
                GroupNode {
                    parent,
                    order: track.order,
                    compose: Some(track.compose_enabled),
                    algo: Some(track.pitch_analysis_algo.clone()),
                },
            );
        }
        groups.validate()?;
        Ok(groups)
    }
    /// Processing settings of an empty parent track also live in the private GUID records; a
    /// parameter commit must not change parent or order as a side effect.
    pub fn with_processing_from(
        &self,
        timeline: &TimelineState,
        aliases: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let mut result = self.clone();
        for (guid, id) in aliases {
            if let (Some(node), Some(track)) = (
                result.nodes.get_mut(guid),
                timeline.tracks.iter().find(|track| &track.id == id),
            ) {
                node.compose = Some(track.compose_enabled);
                node.algo = Some(track.pitch_analysis_algo.clone());
            }
        }
        result.validate()?;
        Ok(result)
    }
}

/// Expands only the parameter delta of the group panel (against the old projection) to physical
/// tracks; unedited child curves are not overwritten by the parent.
pub(crate) fn expand_parameter_changes(
    client: &TimelineState,
    before_grouped: &TimelineState,
    physical: &mut TimelineState,
) -> Result<(), String> {
    let before = physical.clone();
    for track in &mut physical.tracks {
        let root = client
            .resolve_root_track_id(&track.id)
            .ok_or("unknown private parameter root")?;
        if let Some(edited) = client
            .tracks
            .iter()
            .find(|candidate| candidate.id == track.id)
        {
            track.volume = edited.volume;
            track.muted = edited.muted;
            track.solo = edited.solo;
            track.compose_enabled = edited.compose_enabled;
            track.pitch_analysis_algo = edited.pitch_analysis_algo.clone();
        }
        if root != track.id {
            if let (Some(next), Some(old)) = (
                client.tracks.iter().find(|t| t.id == root),
                before_grouped.tracks.iter().find(|t| t.id == root),
            ) {
                if next.compose_enabled != old.compose_enabled {
                    track.compose_enabled = next.compose_enabled;
                }
                if next.pitch_analysis_algo != old.pitch_analysis_algo {
                    track.pitch_analysis_algo = next.pitch_analysis_algo.clone();
                }
            }
        }
        let Some(next) = client.params_by_root_track.get(&root) else {
            continue;
        };
        let old = before_grouped
            .params_by_root_track
            .get(&root)
            .cloned()
            .unwrap_or_else(|| TrackParamsState {
                frame_period_ms: next.frame_period_ms,
                ..Default::default()
            });
        let mut own = before
            .params_by_root_track
            .get(&track.id)
            .cloned()
            .unwrap_or_else(|| TrackParamsState {
                frame_period_ms: next.frame_period_ms,
                ..Default::default()
            });
        if own.frame_period_ms != next.frame_period_ms
            || old.frame_period_ms != next.frame_period_ms
        {
            return Err("private group parameter frame periods differ".into());
        }
        let keys = editable_parameter_curves(next)
            .into_iter()
            .chain(editable_parameter_curves(&old))
            .map(|(key, _)| key)
            .collect::<BTreeSet<_>>();
        for key in keys {
            let curve = |params: &TrackParamsState| {
                editable_parameter_curves(params)
                    .into_iter()
                    .find(|(name, _)| name == &key)
                    .map(|(_, values)| values.to_vec())
                    .unwrap_or_default()
            };
            let incoming = curve(next);
            let previous = curve(&old);
            if incoming == previous {
                continue;
            }
            if incoming.is_empty() {
                set_curve(&mut own, &key, Vec::new());
                continue;
            }
            let mut values = curve(&own);
            values.resize(
                values.len().max(incoming.len()).max(previous.len()),
                pad(&key),
            );
            for (frame, value) in values.iter_mut().enumerate() {
                let new = incoming.get(frame).copied().unwrap_or_else(|| pad(&key));
                if new != previous.get(frame).copied().unwrap_or_else(|| pad(&key)) {
                    *value = new;
                }
            }
            set_curve(&mut own, &key, values);
        }
        for key in next
            .extra_params
            .keys()
            .chain(old.extra_params.keys())
            .collect::<BTreeSet<_>>()
        {
            if next.extra_params.get(key) != old.extra_params.get(key) {
                if let Some(value) = next.extra_params.get(key) {
                    own.extra_params.insert(key.clone(), *value);
                } else {
                    own.extra_params.remove(key);
                }
            }
        }
        if next.pitch_edit_user_modified != old.pitch_edit_user_modified
            || (next.pitch_edit != old.pitch_edit && next.pitch_edit_user_modified)
        {
            own.pitch_edit_user_modified = next.pitch_edit_user_modified;
        }
        physical.params_by_root_track.insert(track.id.clone(), own);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
