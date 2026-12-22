//! Host-item-first clip assembly: the **single** source of the clip set.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/assembly.md

use crate::state::{Clip, TimelineState};
use crate::take_geometry::TakeGeometry;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Tolerance (seconds) for "a region lies inside an item".
pub const CONTAINMENT_EPS_SEC: f64 = 1e-6;

/// One ARA playback region. **Input**, not a clip.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionRow {
    /// Region key, stable within one ARA document; `0` = the host gave none.
    pub key: u64,
    /// Id used when this region becomes a clip on its own (ARA-only host).
    pub clip_id: String,
    /// Model track id it belongs to (from the mapping layer's region-sequence ownership).
    pub track_id: String,
    pub start_sec: f64,
    pub duration_sec: f64,
    pub source_start_sec: f64,
    pub source_end_sec: f64,
    pub playback_rate: f64,
    pub name: String,
    /// ARA audio source persistentID; the kernel renderer uses it to find PCM (**not** a path).
    pub source_id: String,
    /// ARA audio modification (about a take) persistentID.
    pub modification_id: String,
    pub source_sample_rate: f64,
    /// ARA `AudioSource.durationSeconds`; `0` = unknown.
    pub source_duration_sec: f64,
    pub source_channels: i32,
    /// The region's source window is **entirely out of range**: no readable material.
    pub degenerate: bool,
}

/// One take as read from the host; **field-for-field the same shape** as [TakeGeometry], so
/// the assembler can hand the solving to the existing kernel implementation.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeRow {
    /// Host take GUID (stable across sessions).
    pub id: String,
    pub name: String,
    pub active: bool,
    pub geometry: TakeGeometry,
    pub channel_mode: i32,
    /// Take-level MIDI content; None = audio take.
    pub midi_take: Option<crate::midi_take::MidiTakeData>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    /// Host item GUID (unique and stable across sessions in REAPER).
    pub guid: String,
    /// Model id of the host track (a hint from the inventory layer, see [assemble]).
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    pub takes: Vec<TakeRow>,
    /// Index of the active take in `takes`; 0 when out of range.
    pub active_take: usize,
    pub loop_source: bool,
    pub muted: bool,
    pub gain: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRow {
    pub id: String,
    pub name: String,
    pub order: i32,
    pub color: String,
}

#[derive(Debug, Clone, Default)]
pub struct Assembly {
    pub clips: Vec<Clip>,
    /// clip id -> indices of the region rows inside it (ascending by region start).
    pub spans: BTreeMap<String, Vec<usize>>,
    /// Region row indices no item took. **They produce no clip**, readings only.
    pub unbound: Vec<usize>,
    /// Loop clip ids whose period is unknown (`loop_period_sec` cannot be derived from the
    /// host readings).
    pub unknown_loop_period: Vec<String>,
}

impl Assembly {
    pub fn timeline(&self, tracks: &[TrackRow], bpm: f64) -> TimelineState {
        let project_sec = self
            .clips
            .iter()
            .map(|clip| clip.start_sec + clip.length_sec.max(0.0))
            .fold(0.0_f64, f64::max);
        let mut timeline = TimelineState::default();
        timeline.tracks = tracks
            .iter()
            .filter_map(|track| {
                serde_json::from_value::<crate::state::Track>(json!({
                    "id": track.id,
                    "name": track.name,
                    "order": track.order,
                    "color": track.color,
                }))
                .ok()
            })
            .collect();
        timeline.clips = self.clips.clone();
        timeline.bpm = bpm;
        timeline.project_sec = project_sec;
        // Invariant: every clip must have a track. MIDI items have no ARA region, so their
        // track (`host-track-{guid}`) is missing from the region-derived rows; add a
        // placeholder track here (name/order are overwritten by the inventory projection).
        let mut known: BTreeSet<String> = timeline.tracks.iter().map(|t| t.id.clone()).collect();
        for clip in &timeline.clips {
            if !known.insert(clip.track_id.clone()) {
                continue;
            }
            if let Ok(track) = serde_json::from_value::<crate::state::Track>(json!({
                "id": clip.track_id,
                "name": clip.track_id,
                "order": timeline.tracks.len() as i32,
                "compose_enabled": true,
            })) {
                timeline.tracks.push(track);
            }
        }
        timeline
    }

    pub fn regions_per_clip(&self) -> BTreeMap<&str, usize> {
        self.spans
            .iter()
            .map(|(id, rows)| (id.as_str(), rows.len()))
            .collect()
    }
}

/// Whether a region belongs to an item: the only criterion is **containment** within the item
/// span (with `CONTAINMENT_EPS_SEC`); see the docs page for why not equality, intersection or
/// same-source.
pub fn region_belongs_to(row: &RegionRow, item: &ItemRow) -> bool {
    if !(row.start_sec.is_finite() && row.duration_sec.is_finite()) {
        return false;
    }
    if !(item.start_sec.is_finite() && item.length_sec.is_finite()) {
        return false;
    }
    let row_start = row.start_sec;
    let row_end = row.start_sec + row.duration_sec.max(0.0);
    let item_start = item.start_sec;
    let item_end = item.start_sec + item.length_sec.max(0.0);
    row_start >= item_start - CONTAINMENT_EPS_SEC && row_end <= item_end + CONTAINMENT_EPS_SEC
}

/// Picks a **unique** host item for each region: the candidate with the smallest span, then
/// the smallest start; still tied => ambiguous, not attached (`None`).
pub fn attach(items: &[ItemRow], rows: &[RegionRow]) -> Vec<Option<usize>> {
    rows.iter()
        .map(|row| {
            let mut best: Option<(f64, f64, usize)> = None;
            let mut ambiguous = false;
            for (index, item) in items.iter().enumerate() {
                if !region_belongs_to(row, item) {
                    continue;
                }
                let span = item.length_sec.max(0.0);
                let start = item.start_sec;
                match best {
                    None => {
                        best = Some((span, start, index));
                        ambiguous = false;
                    }
                    Some((best_span, best_start, _)) => {
                        // Float equality is "host readings compatible", not bitwise: the
                        // same geometry solved twice always differs in the last digits.
                        let same_span = (span - best_span).abs() <= CONTAINMENT_EPS_SEC;
                        let same_start = (start - best_start).abs() <= CONTAINMENT_EPS_SEC;
                        if same_span && same_start {
                            ambiguous = true;
                        } else if span < best_span - CONTAINMENT_EPS_SEC
                            || (same_span && start < best_start)
                        {
                            best = Some((span, start, index));
                            ambiguous = false;
                        }
                    }
                }
            }
            if ambiguous {
                None
            } else {
                best.map(|(_, _, index)| index)
            }
        })
        .collect()
}

/// Assembles the **single** clip set. Rules (order = priority):
///
/// 1. `items` empty => one clip per region (ARA-only host, zero regression).
/// 2. Otherwise one clip per item, id = `ara-item-{guid}`.
/// 3. Each region attaches to exactly one item (see [attach]); the rest go to `unbound`.
/// 4. A clip's project geometry comes only from the item; its source window only from take
///    geometry.
///
/// Track ownership: the first region's track when the item has regions, else `item.track_id`
/// (rationale in the docs page).
pub fn assemble(items: &[ItemRow], rows: &[RegionRow]) -> Assembly {
    let attached = attach(items, rows);
    let mut assembly = Assembly::default();
    if items.is_empty() {
        for (index, row) in rows.iter().enumerate() {
            match clip_for_region(row) {
                Ok(clip) => {
                    // The fallback path must record `spans` too: `clip_ids` (region key ->
                    // clip id) is derived from it, and `workspace_timeline_locked` filters
                    // by it; without it no clip is published on an ARA-only host.
                    assembly.spans.insert(clip.id.clone(), vec![index]);
                    assembly.clips.push(clip);
                }
                Err(error) => log::warn!("[ara] region {} cannot be assembled: {error}", row.key),
            }
        }
        return assembly;
    }
    // Regions owned by each item (region order kept; sorted by start once below).
    let mut owned: Vec<Vec<usize>> = vec![Vec::new(); items.len()];
    for (index, owner) in attached.iter().enumerate() {
        match owner {
            Some(item) => owned[*item].push(index),
            None => assembly.unbound.push(index),
        }
    }
    for (item_index, item) in items.iter().enumerate() {
        let mut mine = owned[item_index].clone();
        mine.sort_by(|a, b| {
            rows[*a]
                .start_sec
                .partial_cmp(&rows[*b].start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Track ownership: the first region's track wins (see the function doc).
        let track_id = mine
            .first()
            .map(|index| rows[*index].track_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| item.track_id.clone());
        // Media identity: the ARA source of the first region. A document-level fact,
        // independent of whether PCM was granted this round, so it survives a project reopen.
        let media = mine.first().map(|index| &rows[*index]);
        match clip_for_item(item, &track_id, media) {
            Ok(clip) => {
                if clip.loop_enabled && clip.loop_period_sec.is_none() {
                    assembly.unknown_loop_period.push(clip.id.clone());
                }
                if !mine.is_empty() {
                    assembly.spans.insert(clip.id.clone(), mine);
                }
                assembly.clips.push(clip);
            }
            // Per-item failures must be rate-limited: one bad batch repeats the same cause
            // dozens of times.
            Err(error) => {
                crate::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.assembly.item-failed",
                    format_args!("[ara] host item {} cannot be assembled: {error}", item.guid),
                );
            }
        }
    }
    assembly
}

/// The clip of one region (fallback path for ARA-only hosts).
pub fn clip_for_region(row: &RegionRow) -> Result<Clip, String> {
    if row.degenerate {
        log::warn!(
            "[ara] region {} has no readable source window; the clip is kept and plays silence",
            row.key
        );
    }
    let clip_id = row.clip_id.clone();
    let take_id = format!("{clip_id}-take-1");
    // Single publication point of content identity: [`crate::state::ClipContentIdentity`].
    let identity_json = serde_json::to_value(crate::state::ClipContentIdentity::for_ara_source(
        &row.source_id,
    ))
    .ok();
    let name = if row.name.trim().is_empty() {
        clip_id.clone()
    } else {
        row.name.clone()
    };
    build(json!({
        "id": clip_id,
        "track_id": row.track_id,
        "name": name,
        "start_sec": row.start_sec,
        "length_sec": row.duration_sec.max(0.0),
        "active_take_id": take_id,
        "clip_playback_rate": 1.0,
        "takes": [{
            "id": take_id,
            "name": name,
            "source_path": row.source_id,
            "content_id": format!("ara://{}", row.source_id),
            "content_identity": identity_json,
            "source_start_sec": row.source_start_sec,
            "source_end_sec": row.source_end_sec,
            "playback_rate": row.playback_rate,
            // Must be an integer: `ClipTake::source_sample_rate` is `Option<u32>`; a float
            // fails the whole clip's deserialization silently.
            "source_sample_rate": row.source_sample_rate.max(0.0) as u32,
            "duration_sec": row.source_duration_sec,
            "source_channels": row.source_channels.max(0) as u16,
        }],
    }))
}

/// The clip of one host item.
pub fn clip_for_item(
    item: &ItemRow,
    track_id: &str,
    media: Option<&RegionRow>,
) -> Result<Clip, String> {
    let active_index = if item.active_take < item.takes.len() {
        item.active_take
    } else {
        0
    };
    let clip_id = format!("ara-item-{}", item.guid);
    let name = if !item.name.trim().is_empty() {
        item.name.clone()
    } else {
        item.takes
            .get(active_index)
            .map(|take| take.name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| clip_id.clone())
    };
    // Degenerate region => empty source window: geometry and identity stay, audio is silent
    // (the renderer outputs silence for an empty window).
    let degenerate_window = media
        .filter(|row| row.degenerate)
        .map(|row| (row.source_start_sec, row.source_end_sec));
    let window_of = |take: &TakeRow| -> (f64, f64) {
        if let Some(window) = degenerate_window {
            return window;
        }
        take.geometry
            .forward_source_window()
            .map(|window| (window.start(), window.end()))
            // Without a window keep the host coordinates: dropping them would make the host
            // clip vanish. An unreadable direction (`reversed: None`) likewise keeps the
            // segment visible while render/projection do not treat it as forward (see
            // `ara.reversed-window` in `project_host_take_facts_locked`).
            .unwrap_or_else(|| {
                let end = take.geometry.start_offset_sec + take.geometry.consumed_sec();
                (take.geometry.start_offset_sec, end)
            })
    };
    let loop_period_sec = if item.loop_source {
        item.takes
            .get(active_index)
            .and_then(|take| take.geometry.loop_period_sec())
    } else {
        None
    };
    if degenerate_window.is_some() {
        log::warn!(
            "[ara] host item {} maps to a region whose source window is outside the source; \
             the clip keeps its identity and plays silence",
            item.guid
        );
    }
    // Single publication point of content identity: [`crate::state::ClipContentIdentity`].
    let identity_json = media.and_then(|row| {
        serde_json::to_value(crate::state::ClipContentIdentity::for_ara_source(
            &row.source_id,
        ))
        .ok()
    });
    let takes: Vec<serde_json::Value> = item
        .takes
        .iter()
        .map(|take| {
            let (start, end) = window_of(take);
            json!({
                "id": take.id,
                "name": take.name,
                "source_path": media.map(|row| row.source_id.clone()),
                "content_id": media.map(|row| format!("ara://{}", row.source_id)),
                "content_identity": identity_json,
                "source_start_sec": start,
                "source_end_sec": end,
                "playback_rate": take.geometry.play_rate_magnitude(),
                "reversed": take.geometry.is_reversed(),
                "loop_enabled": item.loop_source,
                "channel_mode": take.channel_mode,
                "midi_take": take.midi_take,
                "source_sample_rate": media.map(|row| row.source_sample_rate.max(0.0) as u32),
                "duration_sec": media.map(|row| row.source_duration_sec),
                "source_channels": media.map(|row| row.source_channels.max(0) as u16),
            })
        })
        .collect();
    let active_take_id = item.takes.get(active_index).map(|take| take.id.clone());
    build(json!({
        "id": clip_id,
        "track_id": track_id,
        "name": name,
        "start_sec": item.start_sec,
        "length_sec": item.length_sec.max(0.0),
        "active_take_id": active_take_id,
        "clip_playback_rate": 1.0,
        "clip_gain": item.gain,
        "muted": item.muted,
        "loop_period_sec": loop_period_sec,
        "takes": takes,
    }))
}

/// Lends the **previously published** media identity to clips that found no region this
/// round. Only when all three criteria hold: (1) the clip's active take has no source now;
/// (2) the previous round had one for the same clip id and it is still in `live_sources`;
/// (3) the active take id is unchanged. Only media identity is lent, geometry always comes
/// from the item. Returns how many clips inherited (a reading). Rationale: docs page.
pub fn inherit_media(
    clips: &mut [Clip],
    previous: &[Clip],
    live_sources: &BTreeSet<String>,
) -> usize {
    if clips.is_empty() || previous.is_empty() {
        return 0;
    }
    let by_id: BTreeMap<&str, &Clip> = previous
        .iter()
        .map(|clip| (clip.id.as_str(), clip))
        .collect();
    let mut inherited = 0_usize;
    for clip in clips.iter_mut() {
        // Criterion 1: already has a source => no need to lend (never overwrite: the
        // assembled source is authoritative).
        if clip
            .source_path
            .as_deref()
            .is_some_and(|path| !path.is_empty())
        {
            continue;
        }
        if clip.takes.is_empty() {
            continue;
        }
        let Some(donor) = by_id.get(clip.id.as_str()) else {
            continue;
        };
        let Some(source) = donor.source_path.as_deref().filter(|path| !path.is_empty()) else {
            continue;
        };
        // Criterion 2: the source must still be alive in the document.
        if !live_sources.contains(source) {
            continue;
        }
        // Criterion 3: the active take identity must be unchanged.
        if donor.active_take_id != clip.active_take_id {
            continue;
        }
        let media = donor.active_take().clone();
        let index = clip
            .takes
            .iter()
            .position(|take| Some(take.id.as_str()) == clip.active_take_id.as_deref())
            .unwrap_or(0)
            .min(clip.takes.len() - 1);
        {
            let take = &mut clip.takes[index];
            take.source_path = media.source_path;
            take.source_path_relative = media.source_path_relative;
            take.duration_sec = media.duration_sec;
            take.duration_frames = media.duration_frames;
            take.source_sample_rate = media.source_sample_rate;
            take.source_file_fingerprint = media.source_file_fingerprint;
            take.source_file_mtime = media.source_file_mtime;
            take.source_file_size = media.source_file_size;
            take.content_id = media.content_id;
            // The identity must be lent too ([`crate::state::ClipContentIdentity`] is the
            // whole input of the content key); lending only `source_path` would bring back
            // two different keys computed from paths.
            take.content_identity = media.content_identity;
            take.waveform_preview = media.waveform_preview;
            take.pitch_range = media.pitch_range;
        }
        // Re-materialize the flat projection: `Clip::source_path` projects `active_take()`.
        clip.normalize_takes();
        inherited += 1;
    }
    inherited
}

/// Lends the **previously published** presentation fields (fades, snap offset) to clips
/// reassembled this round, unconditionally by clip id: assembly is not the authority of
/// fades, its values for these fields mean "not observed", not "observed 0". Same discipline
/// as [`inherit_media`]. Returns how many clips inherited (a reading). Rationale: docs page.
pub fn inherit_presentation(clips: &mut [Clip], previous: &[Clip]) -> usize {
    if clips.is_empty() || previous.is_empty() {
        return 0;
    }
    let by_id: BTreeMap<&str, &Clip> = previous
        .iter()
        .map(|clip| (clip.id.as_str(), clip))
        .collect();
    let mut inherited = 0_usize;
    for clip in clips.iter_mut() {
        let Some(donor) = by_id.get(clip.id.as_str()) else {
            continue;
        };
        clip.snap_offset_sec = donor.snap_offset_sec;
        clip.fade_in_sec = donor.fade_in_sec;
        clip.fade_out_sec = donor.fade_out_sec;
        // Auto crossfades are a separate field group from manual fades (see `Clip`); lend
        // both or the auto ones still flash.
        clip.auto_fade_in_sec = donor.auto_fade_in_sec;
        clip.auto_fade_out_sec = donor.auto_fade_out_sec;
        clip.fade_in_shape = donor.fade_in_shape;
        clip.fade_out_shape = donor.fade_out_shape;
        clip.fade_in_dir = donor.fade_in_dir;
        clip.fade_out_dir = donor.fade_out_dir;
        // S is the second curvature axis (host >= 7.81); not geometry either.
        clip.fade_in_s = donor.fade_in_s;
        clip.fade_out_s = donor.fade_out_s;
        inherited += 1;
    }
    inherited
}

fn build(value: serde_json::Value) -> Result<Clip, String> {
    let mut clip: Clip = serde_json::from_value(value).map_err(|error| error.to_string())?;
    // Materialize the active take into the flat projection, same step as project load.
    clip.normalize_takes();
    Ok(clip)
}

#[cfg(test)]
mod tests;
