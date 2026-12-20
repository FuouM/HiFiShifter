//! The **single** projection of host facts onto timeline clips (invariant I-1).
//!
//! Design notes: docs/backend/hifishifter-plugin/host/facts.md

use hifishifter_kernel::state::Clip;
use std::collections::BTreeMap;

use super::geometry::host_value_compatible;
use super::{UiItem, UiTrack};

/// Projection scope. Both timelines get exactly the same fields; the scope only documents the
/// call site (editor timeline serves display/parameter geometry, render timeline serves audio).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectScope {
    /// Editor timeline (ids carry the GUI namespace).
    Editor,
    /// Render input timeline (document-domain ids).
    Render,
}

impl ProjectScope {
    /// For diagnostic readings (the `[geom]` line carries the scope).
    #[allow(dead_code)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Render => "render",
        }
    }
}

/// Result of one projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectReport {
    /// The clip matched an item in the host inventory.
    pub applied: bool,
    /// A field was really rewritten (decides whether the render cache is invalidated).
    pub changed: bool,
}

/// Host facts of one item (a copy **frozen** from the inventory).
#[derive(Clone, Debug)]
struct ItemFacts {
    start_sec: f64,
    length_sec: f64,
    /// Magnitude of `D_PLAYRATE` = effective playback rate.
    playback_rate: f64,
    reversed: bool,
    loop_source: bool,
    channel_mode: i32,
    muted: bool,
    item_gain: f64,
    group_id: i32,
    snap_offset_sec: f64,
    /// Per-take rate (take id -> `D_PLAYRATE` magnitude).
    takes: Vec<(String, f64)>,
}

/// A **read-only snapshot** of the host inventory: item GUID -> facts. Frozen rather than
/// borrowed: callers iterate `&mut timeline.clips` while reading `ui_tracks`, and writing the
/// timeline under the `ui_tracks` lock violates the lock order (see `document.rs`).
#[derive(Debug, Default)]
pub(crate) struct HostFacts {
    items: BTreeMap<String, ItemFacts>,
}

impl HostFacts {
    /// Empty table: hosts without a native inventory (ARA-only) take this branch.
    #[allow(dead_code)]
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    /// Builds from a host inventory snapshot.
    pub(crate) fn from_tracks<'a>(tracks: impl IntoIterator<Item = &'a UiTrack>) -> Self {
        let mut items = BTreeMap::new();
        for track in tracks {
            for item in &track.items {
                items.insert(item.geometry.item_id.clone(), item_facts(item));
            }
        }
        Self { items }
    }

    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The item's host rate (diagnostics; writes go only through [`Self::project`]).
    #[allow(dead_code)]
    pub(crate) fn playback_rate(&self, guid: &str) -> Option<f64> {
        self.items.get(guid).map(|facts| facts.playback_rate)
    }

    /// Writes host facts into `clip`. The **only** place allowed to write these fields:
    ///
    /// - position / length: only when the reading is finite and the length positive;
    /// - rate: take layer first, then `normalize_takes` materialises the flat field;
    /// - direction / loop source / channel mode: both the take and the flat projection;
    /// - mute / item gain / grouping / snap offset: item-level facts.
    pub(crate) fn project(
        &self,
        clip: &mut Clip,
        guid: &str,
        _scope: ProjectScope,
    ) -> ProjectReport {
        let Some(facts) = self.items.get(guid) else {
            return ProjectReport::default();
        };
        let mut changed = false;
        if facts.start_sec.is_finite() && facts.length_sec.is_finite() && facts.length_sec > 0.0 {
            changed |= write_f64(&mut clip.start_sec, facts.start_sec);
            changed |= write_f64(&mut clip.length_sec, facts.length_sec);
        }
        if facts.snap_offset_sec.is_finite() {
            changed |= write_f64(&mut clip.snap_offset_sec, facts.snap_offset_sec);
        }
        let group = if facts.group_id == 0 {
            None
        } else {
            Some(format!("host-group-{}", facts.group_id))
        };
        if clip.group_id != group {
            clip.group_id = group;
            changed = true;
        }
        if clip.muted != facts.muted {
            clip.muted = facts.muted;
            changed = true;
        }
        changed |= write_item_gain(clip, facts.item_gain);
        // -- take-level facts --
        //
        // The clip layer rate is `clip_playback_rate` (item level); the take layer is the rest.
        // The host `D_PLAYRATE` is the **effective** rate, so divide it back before writing.
        let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
            clip.clip_playback_rate as f64
        } else {
            1.0
        };
        // Direction / loop source / channel mode go to the active take only (`item.geometry`
        // describes the bound take); writing inactive takes would pollute their geometry.
        let active_index = clip
            .active_take_id
            .as_deref()
            .and_then(|id| clip.takes.iter().position(|take| take.id == id));
        let mut takes_changed = false;
        let channel =
            hifishifter_kernel::channel_mode::TakeChannelMode::normalize_raw(facts.channel_mode);
        for (index, take) in clip.takes.iter_mut().enumerate() {
            let host_rate = facts
                .takes
                .iter()
                .find(|(id, _)| id == &take.id || take.id.ends_with(id.as_str()))
                .map(|(_, rate)| *rate)
                .unwrap_or(facts.playback_rate);
            if host_rate.is_finite() && host_rate > 0.0 {
                let wanted = (host_rate / clip_rate).clamp(0.1, 10.0) as f32;
                if !host_value_compatible(take.playback_rate as f64, wanted as f64) {
                    take.playback_rate = wanted;
                    takes_changed = true;
                }
            }
            let is_active = active_index.is_none_or(|active| active == index);
            if !is_active {
                continue;
            }
            if take.reversed != facts.reversed {
                take.reversed = facts.reversed;
                takes_changed = true;
            }
            if take.loop_enabled != facts.loop_source {
                take.loop_enabled = facts.loop_source;
                takes_changed = true;
            }
            if take.channel_mode != channel {
                take.channel_mode = channel;
                takes_changed = true;
            }
        }
        if clip.reversed() != facts.reversed {
            clip.set_reversed(facts.reversed);
            changed = true;
        }
        if clip.loop_enabled() != facts.loop_source {
            clip.set_loop_enabled(facts.loop_source);
            changed = true;
        }
        let channel =
            hifishifter_kernel::channel_mode::TakeChannelMode::normalize_raw(facts.channel_mode);
        if clip.channel_mode() != channel {
            clip.set_channel_mode(channel);
            changed = true;
        }
        if takes_changed {
            // Must materialise: the flat fields are what every render reader uses
            // (`render/input.rs`, layout key, `pitch_analysis`); writing only the take layer
            // changes a copy nobody reads.
            clip.normalize_takes();
            changed = true;
        }
        ProjectReport {
            applied: true,
            changed,
        }
    }
}

fn item_facts(item: &UiItem) -> ItemFacts {
    let g = &item.geometry;
    ItemFacts {
        start_sec: g.start_sec,
        length_sec: g.duration_sec,
        playback_rate: g.playback_rate,
        reversed: g.reversed,
        loop_source: g.loop_source,
        channel_mode: g.channel_mode,
        muted: g.muted,
        item_gain: g.item_gain,
        group_id: g.group_id,
        snap_offset_sec: g.snap_offset_sec,
        takes: item
            .takes
            .iter()
            .map(|take| (take.geometry.take_id.clone(), take.geometry.playback_rate))
            .collect(),
    }
}

/// Writes one f64 field; returns whether it really changed.
fn write_f64(target: &mut f64, value: f64) -> bool {
    if host_value_compatible(*target, value) {
        return false;
    }
    *target = value;
    true
}

/// Writes only the item mute (the write port of `project_host_mutes_locked`).
pub(crate) fn write_mute(clip: &mut Clip, muted: bool) -> bool {
    if clip.muted == muted {
        return false;
    }
    clip.muted = muted;
    true
}

/// Writes only the item gain (the write port of `display_item_gain`). Item layer only: never
/// `clip.gain` (active take projection) and never `takes[].gain` (the host already applied
/// `D_VOL`; see `decorate_item_gain` in `editor/workspace.rs`).
pub(crate) fn write_item_gain(clip: &mut Clip, gain: f64) -> bool {
    let gain = hifishifter_kernel::gain::clamp_gain(gain as f32);
    if host_value_compatible(clip.clip_gain as f64, gain as f64) {
        return false;
    }
    clip.clip_gain = gain;
    true
}

#[cfg(test)]
mod tests;
