// Converts REAPER project / clipboard data (parsed by reaper_parser) into a HiFiShifter
// TimelineState. Design notes: docs/backend/hifishifter-kernel/interchange/reaper/import.md

use crate::audio_utils::try_read_audio_header_only;
use crate::interchange::reaper::parser::{
    self, item_time_to_take_env_u, reaper_fade_auto_length_sec, reaper_fade_effective_length_sec,
    reaper_fade_manual_length_sec, stretch_segments_full_cover, ReaperData, ReaperEnvelope,
    ReaperItem, ReaperMidiEvent, ReaperMidiSourceData, ReaperTake, ReaperTrack,
};
use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;
use crate::state::{
    Clip, PitchAnalysisAlgo, TempoPointData, TimelineState, Track, TrackParamsState,
};
use crate::take_geometry::ForwardWindow;
use crate::{channel_mode, config, gain, midi_take};
use midi_take::{MidiExpressionEvent, MidiExpressionKind};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Frame period (seconds)
const FRAME_PERIOD: f64 = 0.005;

/// RPP defensive upper bound (seconds): extreme POSITION / LENGTH / envelope point positions of
/// corrupt data must not resize frame vectors to an unallocatable size (24 h = 1.7e7 frames).
/// Out-of-range input is clamped and shows up as truncated content.
const MAX_IMPORT_ITEM_SEC: f64 = 86_400.0;
const MAX_IMPORT_FRAME_IDX: usize = (MAX_IMPORT_ITEM_SEC / FRAME_PERIOD) as usize;

fn clamp_import_position(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(-MAX_IMPORT_ITEM_SEC, MAX_IMPORT_ITEM_SEC)
    } else {
        0.0
    }
}

fn clamp_import_length(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, MAX_IMPORT_ITEM_SEC)
    } else {
        0.0
    }
}

/// Frame index clamp: folds any finite seconds value into a safe frame index range.
fn clamp_import_frame(sec: f64) -> usize {
    if !sec.is_finite() {
        return 0;
    }
    ((sec / FRAME_PERIOD).floor().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX)
}

/// Segment overlap limit (seconds)
const SEGMENT_OVERLAP_MAX_SEC: f64 = 0.1;

/// Transition length between adjacent segments: 50% of the shorter segment, capped.
fn segment_overlap_sec(left_timeline_sec: f64, right_timeline_sec: f64) -> f64 {
    left_timeline_sec
        .max(0.0)
        .min(right_timeline_sec.max(0.0))
        .mul_add(0.5, 0.0)
        .min(SEGMENT_OVERLAP_MAX_SEC * 0.5)
}

/// Track colour palette (same as state.rs / vocalshifter_import.rs, starting with grey)
const TRACK_COLORS: &[&str] = &[
    "#74787e", "#4a8fd1", "#7b6bc4", "#43a875", "#cf6f2e", "#f087b5", "#b845a5", "#f0d25e",
    "#d94f4a",
];

fn clip_color() -> String {
    "#4fc3f7".to_string()
}

fn new_track_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn new_clip_id() -> String {
    format!("clip_{}", uuid::Uuid::new_v4())
}

fn is_audio_supported(path: &str) -> bool {
    crate::media::is_media_extension(Path::new(path))
}

/// Converts REAPER's linear volume multiplier to a HiFiShifter gain. Item trim x take volume
/// reaches +24 dB (16x), matching the `crate::gain` range. A negative take volume
/// (phase inversion in REAPER) takes the absolute value to keep loudness.
fn convert_volume(vol: f64) -> f32 {
    gain::clamp_gain(vol.abs() as f32)
}

// Since v4 the Clip stores REAPER's fade shape/curvature values directly (no named-curve enum).
use super::parser::reaper_fade_shape_dir;

/// Computes the item fades, split into "manual fade length" (index 1) and "auto crossfade
/// length" (index 2).
///
/// Returns `(manual_fade_in_sec, manual_fade_out_sec, auto_fade_in_sec, auto_fade_out_sec)`.
/// Fades come only from the FADEIN/FADEOUT lines (the take volume envelope is not used to
/// derive fades); see the design notes.
fn effective_item_fades(
    item: &ReaperItem,
    take: &ReaperTake,
    item_length: f64,
) -> (f64, f64, f64, f64) {
    let max_len = item_length.max(0.0);

    // Fade existence and source choice (take first, then item) follow the effective length
    // (auto length when the auto crossfade is active, else manual).
    let (fade_in_manual, fade_in_auto);
    if reaper_fade_effective_length_sec(&take.fade_in) > 1e-9 {
        fade_in_manual = reaper_fade_manual_length_sec(&take.fade_in);
        fade_in_auto = reaper_fade_auto_length_sec(&take.fade_in);
    } else {
        fade_in_manual = reaper_fade_manual_length_sec(&item.fade_in);
        fade_in_auto = reaper_fade_auto_length_sec(&item.fade_in);
    }
    let (fade_out_manual, fade_out_auto);
    if reaper_fade_effective_length_sec(&take.fade_out) > 1e-9 {
        fade_out_manual = reaper_fade_manual_length_sec(&take.fade_out);
        fade_out_auto = reaper_fade_auto_length_sec(&take.fade_out);
    } else {
        fade_out_manual = reaper_fade_manual_length_sec(&item.fade_out);
        fade_out_auto = reaper_fade_auto_length_sec(&item.fade_out);
    }

    (
        fade_in_manual.clamp(0.0, max_len),
        fade_out_manual.clamp(0.0, max_len),
        fade_in_auto.clamp(0.0, max_len),
        fade_out_auto.clamp(0.0, max_len),
    )
}

/// Builds the shared take geometry input from a parsed RPP take. It only adapts: the window
/// solution lives in [`crate::take_geometry`] and must match the ARA plugin
/// bit for bit.
fn take_geometry(
    take: &ReaperTake,
    item_length_sec: f64,
    media_duration_sec: Option<f64>,
    is_reversed: bool,
    is_loop: bool,
) -> crate::take_geometry::TakeGeometry {
    use crate::take_geometry::TakeGeometry;
    let section = take.source.as_ref().and_then(|source| {
        source.section_start_sec.and_then(|start_sec| {
            // Judge by MODE bits: `MODE 1/3` is the whole media (STARTPOS/LENGTH ignored); using
            // them as section bounds would shift a reversed take by `2*soffs - D`.
            crate::take_geometry::section_from_rpp(
                source.section_mode,
                start_sec,
                source.section_length_sec,
            )
        })
    });
    TakeGeometry {
        start_offset_sec: take.s_offs,
        item_length_sec,
        // Keep the sign: the app uses `play_rate < 0` as one source of reverse.
        play_rate_signed: take.play_rate.first().copied().unwrap_or(1.0),
        media_duration_sec,
        section,
        // `Some`: the direction (`play_rate < 0 || section_mode_reversed`, a MODE bit) is
        // always readable from the `.rpp`.
        reversed: Some(is_reversed),
        loop_enabled: is_loop,
    }
}

fn reaper_take_volume(values: &[f64], explicit_take: bool) -> f64 {
    // Layout is decided by "default take vs explicit take" (not by length heuristics):
    // - default take (ITEM VOLPAN): <item trim> <pan> <take volume> <pan law>
    //   => volume = [2];
    // - explicit take (TAKEVOLPAN): <pan> <take volume> <pan law> => volume = [1].
    // volume may be 0 (mute), negative (inverted) or > 1 (boost); only non-finite is excluded.
    let idx = if explicit_take { 1 } else { 2 };
    values
        .get(idx)
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
}

/// Item-level trim (`VOLPAN[0]`, REAPER item gain / `D_VOL`), kept separate from the take
/// volume (they are two knobs in REAPER).
fn item_trim_gain(item: &ReaperItem) -> f64 {
    item.default_take
        .vol_pan
        .first()
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
}

fn take_linear_gain(item: &ReaperItem, take: &ReaperTake, take_volume_overridden: bool) -> f64 {
    // REAPER audible gain = item trim (VOLPAN[0]) x take volume (VOLPAN[2] / TAKEVOLPAN[1]).
    //
    // take_volume_overridden: an active VOLENV replaces the take volume knob (item trim is
    // unaffected), so the knob is neutralised to 1.0 and the envelope becomes the track curve.
    let explicit_take = item
        .takes
        .iter()
        .any(|candidate| std::ptr::eq(candidate, take));
    let vol = if take_volume_overridden {
        1.0
    } else {
        reaper_take_volume(&take.vol_pan, explicit_take)
    };
    if vol != 0.0 {
        // Returns only the take volume: item trim goes separately into `Clip::clip_gain`.
        return vol;
    }

    // Some multi-take projects write TAKEVOLPAN of non-main takes as 0 while the audible volume
    // is inherited from the main take; fall back for explicit takes only.
    if !explicit_take {
        return 0.0;
    }

    let fallback = reaper_take_volume(&item.default_take.vol_pan, false);
    if fallback != 0.0 {
        fallback
    } else {
        0.0
    }
}

/// Whether the take has an active volume envelope (absolute semantics: the knob is replaced).
fn take_volume_envelope_active(take: &ReaperTake) -> bool {
    find_active_envelope(&take.envelopes, VOL_ENV_TYPES).is_some()
}

/// Index of the active take of a REAPER Item in `[default_take] + takes`; follows the
/// selection rule of `ReaperItem::active_take()`.
fn reaper_active_take_index(item: &ReaperItem) -> usize {
    for (idx, take) in item.takes.iter().enumerate() {
        if take.selected {
            return idx + 1;
        }
    }
    if item.default_take.source.is_some() {
        return 0;
    }
    for (idx, take) in item.takes.iter().enumerate() {
        if take.source.is_some() {
            return idx + 1;
        }
    }
    0
}

/// Converts one REAPER audio Take into a HiFiShifter `ClipTake`. A Take with its path is
/// returned even when the source is missing/unsupported, keeping REAPER's take count and order.
fn build_audio_clip_take(
    item: &ReaperItem,
    take: &ReaperTake,
    base_dir: Option<&Path>,
    skipped_files: &mut Vec<String>,
) -> crate::state::ClipTake {
    let item_loop = if item.has_loop_token {
        item.is_loop
    } else {
        config::loop_new_clips_default()
    };
    // A take with its own active VOLENV has its volume knob replaced (judged per take).
    let take_volume_overridden = take_volume_envelope_active(take);
    let raw_play_rate = take.play_rate.first().copied().unwrap_or(1.0);
    let source_section_reversed = take
        .source
        .as_ref()
        .is_some_and(|src| crate::take_geometry::section_mode_reversed(src.section_mode));
    let item_reversed = raw_play_rate < 0.0 || source_section_reversed;
    let play_rate = raw_play_rate.abs().max(0.01);

    let raw_path = take
        .source
        .as_ref()
        .map(|src| src.resolved_path().to_string())
        .unwrap_or_default();
    let audio_path = resolve_path(&raw_path, base_dir);

    let mut duration_sec = None;
    let mut duration_frames = None;
    let mut source_sample_rate = None;
    let mut source_channels: Option<u16> = None;
    let mut pitch_range = None;
    if !raw_path.is_empty() && Path::new(&audio_path).exists() {
        if !is_audio_supported(&audio_path) {
            skipped_files.push(raw_path.clone());
        } else if let Some(info) = try_read_audio_header_only(Path::new(&audio_path)) {
            duration_sec = Some(info.duration_sec);
            duration_frames = Some(info.total_frames);
            source_sample_rate = Some(info.sample_rate);
            source_channels = if info.channels > 0 {
                Some(info.channels)
            } else {
                None
            };
            pitch_range = Some(PitchRange {
                min: -24.0,
                max: 24.0,
            });
        } else {
            skipped_files.push(raw_path.clone());
        }
    } else if !raw_path.is_empty() {
        skipped_files.push(raw_path.clone());
    }

    // The source window comes from the shared solver (including reverse mirror restoration).
    // There is no "zero length fallback" any more (it was dead code); see the design notes.
    let geometry = take_geometry(take, item.length, duration_sec, item_reversed, item_loop);
    let window = match geometry.forward_source_window() {
        Some(window) => window,
        None => {
            // None is legal input: the media duration of a reverse take is not always known
            // (missing source / header failure), so the mirror axis does not exist. Degrade by the
            // kernel contract: keep host mirror coordinates, window = [SOFFS, SOFFS + consumed].
            ForwardWindow::new(
                take.s_offs.max(0.0),
                take.s_offs.max(0.0) + geometry.consumed_sec(),
            )
            // Degenerate input (item length NaN) gives no window either: treat as "no content"
            // (the take renders as silence). `0..0` always forms a window.
            .unwrap_or_else(|| ForwardWindow::new(0.0, 0.0).expect("0..0 is always a window"))
        }
    };
    let (source_start, source_end) = (window.start(), window.end());

    let name = if take.name.trim().is_empty() {
        clip_name_from_path(&audio_path)
    } else {
        take.name.clone()
    };

    crate::state::ClipTake {
        content_id: None,
        content_identity: None,
        id: new_clip_id().replace("clip_", "take_"),
        name,
        gain: convert_volume(take_linear_gain(item, take, take_volume_overridden)),
        source_path: if raw_path.is_empty() {
            None
        } else {
            Some(audio_path)
        },
        source_path_relative: None,
        duration_sec,
        duration_frames,
        source_sample_rate,
        source_file_fingerprint: None,
        source_file_mtime: None,
        source_file_size: None,
        waveform_preview: None,
        pitch_range,
        source_start_sec: source_start,
        source_end_sec: source_end,
        playback_rate: (play_rate as f32).clamp(0.1, 10.0),
        reversed: item_reversed,
        loop_enabled: item_loop,
        channel_mode: channel_mode::TakeChannelMode::from_reaper_chanmode(take.chan_mode).raw(),
        source_channels,
        // REAPER `CHANMODE` is authoritative, not our inference: seal it as a user decision so the
        // automatic channel scan never rewrites it (see `channel_policy`); record the raw mode.
        channel_decision: Some(crate::channel_decision::ChannelDecisionRecord::user(
            channel_mode::TakeChannelMode::from_reaper_chanmode(take.chan_mode).raw(),
        )),
        midi_note_data: None,
        midi_fill_gaps: false,
        syllable_analysis: None,
        game_block_baseline: None,
        stretch_markers: Vec::new(),
        envelopes: None,

        midi_take: None,
    }
}

pub struct ReaperImportResult {
    pub timeline: TimelineState,
    pub skipped_files: Vec<String>,
    pub beats_per_bar: u32,
    /// Tempo Map built from the project TEMPO / TEMPOENVEX data (None = no real change).
    pub tempo_map: Option<Vec<TempoPointData>>,
}

/// Imports a REAPER project file (.rpp). `as_pitch_source` decides whether the project's MIDI
/// items become pitch sources (reference lines overriding the pitch curve); applied after the
/// conversion instead of being threaded through private functions.
pub fn import_rpp(path: &Path, as_pitch_source: bool) -> Result<ReaperImportResult, String> {
    let data = parser::parse_rpp_file(path)?;
    let rpp_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut result = convert_reaper_data(data, Some(rpp_dir), 120.0)?;
    apply_midi_import_pitch_source(&mut result, as_pitch_source);
    Ok(result)
}

/// Sets / clears the pitch-source flag on all MIDI content of the import result, and refreshes
/// the legacy mirror (`midi_note_data` only makes sense for takes "as source"; same semantics as
/// `ClipTake::sync_legacy_midi_mirror`).
fn apply_midi_import_pitch_source(result: &mut ReaperImportResult, as_pitch_source: bool) {
    let source = as_pitch_source.then(midi_take::PitchSourceOptions::default);
    for clip in &mut result.timeline.clips {
        let Some(data) = clip.midi_take_mut() else {
            continue;
        };
        data.pitch_source =
            source.map_or_else(Default::default, midi_take::PitchSourceState::enabled_with);
        if source.is_some() {
            data.preview.enabled = false;
        }
    }
    for clip in &mut result.timeline.clips {
        if clip.midi_take().is_some() {
            clip.sync_legacy_midi_mirror();
        }
    }
}

/// Imports REAPER clipboard data.
///
/// - `playhead_sec`: current cursor position
/// - `selected_track_idx`: index of the user-selected track in `ordered_track_ids`
/// - `ordered_track_ids`: existing track IDs sorted by order
pub fn import_reaper_clipboard(
    data: &[u8],
    playhead_sec: f64,
    selected_track_idx: usize,
    ordered_track_ids: &[String],
    ordered_track_volumes: &[f32],
    project_bpm: f64,
    next_track_order: i32,
    as_pitch_source: bool,
) -> Result<ReaperImportResult, String> {
    let reaper_data = parser::parse_clipboard_bytes(data)?;
    let mut result = convert_reaper_data_clipboard(
        reaper_data,
        playhead_sec,
        selected_track_idx,
        ordered_track_ids,
        ordered_track_volumes,
        project_bpm,
        next_track_order,
    )?;
    apply_midi_import_pitch_source(&mut result, as_pitch_source);
    Ok(result)
}

/// Clipboard import: with Track blocks create new tracks (full .rpp way); with plain Item data
/// (including TRACKSKIP) paste onto the selected and following tracks, offset to the cursor.
fn convert_reaper_data_clipboard(
    data: ReaperData,
    playhead_sec: f64,
    selected_track_idx: usize,
    ordered_track_ids: &[String],
    ordered_track_volumes: &[f32],
    project_bpm: f64,
    next_track_order: i32,
) -> Result<ReaperImportResult, String> {
    if data.is_track_data {
        // With Track info create new tracks; clipboard data may lack TEMPO, pass the fallback BPM
        convert_reaper_data(data, None, project_bpm)
    } else {
        // Plain Items (maybe with TRACKSKIP): paste onto existing tracks, offset to the cursor
        convert_reaper_items_to_existing_tracks(
            data,
            playhead_sec,
            selected_track_idx,
            ordered_track_ids,
            ordered_track_volumes,
            project_bpm,
            next_track_order,
        )
    }
}

/// Test helper (test builds only): imports parsed clipboard data in item mode into one target
/// track (fader 1.0) for export/import round trip tests.
#[cfg(test)]
pub(crate) fn test_import_items_for_round_trip(
    data: ReaperData,
    playhead_sec: f64,
) -> Result<ReaperImportResult, String> {
    convert_reaper_items_to_existing_tracks(
        data,
        playhead_sec,
        0,
        &["track_1".to_string()],
        &[1.0],
        120.0,
        0,
    )
}

/// Pastes plain Item clipboard data onto existing tracks: the first audio block aligns to the
/// cursor; the TRACKSKIP offset maps to the existing tracks below selected_track.
fn convert_reaper_items_to_existing_tracks(
    data: ReaperData,
    playhead_sec: f64,
    selected_track_idx: usize,
    ordered_track_ids: &[String],
    ordered_track_volumes: &[f32],
    project_bpm: f64,
    next_track_order: i32,
) -> Result<ReaperImportResult, String> {
    let mut skipped_files: Vec<String> = Vec::new();
    let mut clips: Vec<Clip> = Vec::new();
    let mut reaper_group_map: HashMap<i32, Vec<String>> = HashMap::new();
    let mut new_tracks: Vec<Track> = Vec::new();
    // New track mapping: target_track_idx to track_id
    let mut created_track_ids: std::collections::HashMap<usize, String> =
        std::collections::HashMap::new();
    // track_id → pitch offset accumulator
    let mut pitch_offset_by_track: std::collections::HashMap<String, Vec<PitchFrameAccumulator>> =
        std::collections::HashMap::new();
    // track_id to take envelope promotion / ENVSEG segment curve accumulator
    let mut curves_by_track: std::collections::HashMap<String, CurveAccum> =
        std::collections::HashMap::new();

    // Start order of auto-created tracks: order may be sparse (caller passes max(next_track_order,
    // existing max order + 1)), or new tracks could land in the middle of the display sequence.
    let mut next_order = next_track_order.max(ordered_track_ids.len() as i32);

    // Smallest item position, used to offset to the playhead (empty set: INFINITY, offset 0; never
    // fall back to f64::MAX, it yields a garbage offset of ~-1.8e308 that drops envelope segments).
    let min_position = data
        .tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .map(|item| item.position)
        .fold(f64::INFINITY, f64::min);
    let time_offset = if min_position.is_finite() {
        playhead_sec - min_position
    } else {
        0.0
    };

    // Counted, not logged per segment: the kernel log budget forbids a log line per entity.
    let mut envseg_volume_kept_absolute = 0usize;
    for (track_idx, reaper_track) in data.tracks.iter().enumerate() {
        // Find the HiFiShifter track for this Reaper track
        let track_offset = data
            .track_offsets
            .get(track_idx)
            .copied()
            .unwrap_or(track_idx);
        let target_track_idx = selected_track_idx + track_offset;
        let target_track_id = if target_track_idx < ordered_track_ids.len() {
            ordered_track_ids[target_track_idx].clone()
        } else if let Some(id) = created_track_ids.get(&target_track_idx) {
            // A track was already created for this index
            id.clone()
        } else {
            // Beyond the existing tracks: create a new one
            let tid = new_track_id();
            let color_idx = (ordered_track_ids.len() + new_tracks.len()) % TRACK_COLORS.len();
            new_tracks.push(Track {
                id: tid.clone(),
                name: format!("Track {}", next_order + 1),
                parent_id: None,
                order: next_order,
                muted: false,
                solo: false,
                volume: 1.0,
                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color: TRACK_COLORS[color_idx].to_string(),
            });
            created_track_ids.insert(target_track_idx, tid.clone());
            next_order += 1;
            tid
        };

        {
            let track_pitch_accum = pitch_offset_by_track
                .entry(target_track_id.clone())
                .or_default();
            let track_curves_accum = curves_by_track.entry(target_track_id.clone()).or_default();

            for item in &reaper_track.items {
                process_item(
                    item,
                    &target_track_id,
                    None, // no base dir for clipboard
                    time_offset,
                    &mut clips,
                    &mut skipped_files,
                    track_pitch_accum,
                    track_curves_accum,
                    project_bpm,
                    &mut reaper_group_map,
                );
            }
        }

        // ── ENVSEG track envelope segments (carried by the item clipboard) ──
        // Coordinates are segment-relative (project position = seg_range[0] + PT); blocks without
        // SEG_RANGE are read as absolute project seconds.
        for env in &reaper_track.envelopes {
            if !envelope_is_active(env) {
                continue;
            }
            let kind = if env_type_matches(&env.env_type, VOL_ENV_TYPES) {
                Some("volume")
            } else if env_type_matches(&env.env_type, PAN_ENV_TYPES) {
                Some("pan")
            } else if env_type_matches(&env.env_type, MUTE_ENV_TYPES) {
                Some(MUTE_GATE_KEY)
            } else {
                None
            };
            let Some(key) = kind else {
                continue;
            };
            let mut points = if key == "pan" {
                reaper_pan_env_points(env)
            } else {
                reaper_env_points(env)
            };
            if points.is_empty() {
                continue;
            }
            // VOLENV2 of an ENVSEG segment is absolute while HiFiShifter curves are relative to the
            // track fader: divide (take promotion curves are already relative).
            if key == "volume" {
                let track_volume = ordered_track_volumes
                    .get(target_track_idx)
                    .copied()
                    .unwrap_or(1.0);
                if track_volume.abs() < 1e-6 {
                    envseg_volume_kept_absolute += 1;
                } else {
                    points = points
                        .into_iter()
                        .map(|(p, v, s)| (p, v / track_volume as f64, s))
                        .collect();
                }
            }
            let curves = curves_by_track.entry(target_track_id.clone()).or_default();
            match env.seg_range.as_ref() {
                Some(range) => {
                    // Native REAPER semantics: SEG_RANGE = [start s, end s, start QN, end QN]
                    // (second field is the end, not a length), PT is project-absolute seconds.
                    //
                    // M2 (main path, native): seg_start > 0 and all points >= seg_start means
                    // absolute seconds, shifted by seg_start (the segment moves with the items).
                    //
                    // M1 (fallback, old/third-party): points < seg_start are segment-relative,
                    // segment start = seg_range[0].
                    let seg_start = range.first().copied().unwrap_or(0.0).max(0.0);
                    let absolute =
                        seg_start > 1e-6 && points.iter().all(|(p, _, _)| *p >= seg_start - 1e-6);
                    let points = if absolute {
                        points
                            .into_iter()
                            .map(|(p, v, s)| (p - seg_start, v, s))
                            .collect()
                    } else {
                        points
                    };
                    let span_start = seg_start + time_offset;
                    // SEG_RANGE[1]: > seg_start is the end (native), <= seg_start a length (old
                    // form); missing falls back to the point span.
                    let span_end = match range.get(1).copied() {
                        Some(end) if end.is_finite() && end > seg_start + 1e-9 => end + time_offset,
                        Some(len) if len.is_finite() && len > 0.0 => span_start + len,
                        _ => span_start + points.last().map(|(p, _, _)| *p).unwrap_or(0.0),
                    };
                    overwrite_accum_span(curves, key, &points, span_start, span_end, span_start);
                }
                None => {
                    // No SEG_RANGE: absolute project seconds (+ cursor alignment offset).
                    let span_start =
                        (points.first().map(|(p, _, _)| *p).unwrap_or(0.0) + time_offset).max(0.0);
                    let span_end = points.last().map(|(p, _, _)| *p).unwrap_or(0.0) + time_offset;
                    overwrite_accum_span(curves, key, &points, span_start, span_end, 0.0);
                }
            }
        }
    }
    if envseg_volume_kept_absolute > 0 {
        log::warn!(
            "reaper_import: target track volume ~0, ENVSEG volume kept absolute \
             ({envseg_volume_kept_absolute} segment(s))"
        );
    }

    // Build the pitch offset data to apply
    let project_end = clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(32.0_f64, f64::max);
    let frame_period_ms = FRAME_PERIOD * 1000.0;
    let total_frames = ((project_end * 1000.0 / frame_period_ms).ceil() as usize).max(1);

    let mut params_by_root_track: BTreeMap<String, TrackParamsState> = BTreeMap::new();
    for (track_id, accum) in &pitch_offset_by_track {
        if accum.is_empty() || track_id.is_empty() {
            continue;
        }
        let offset_frames = build_pitch_frames(accum, total_frames);
        // Record only when there is a non-zero offset
        if offset_frames.iter().any(|&v| v.abs() > 1e-6) {
            params_by_root_track
                .entry(track_id.clone())
                .or_insert_with(|| TrackParamsState {
                    frame_period_ms,
                    ..TrackParamsState::default()
                })
                .pending_pitch_offset = Some(offset_frames);
        }
    }

    // Take envelope promotion + ENVSEG segments to extra_curves (MUTE gate multiplied into volume).
    for (track_id, accum) in &curves_by_track {
        let curves = build_extra_curves_from_accum(accum, total_frames);
        if curves.is_empty() {
            continue;
        }
        params_by_root_track
            .entry(track_id.clone())
            .or_insert_with(|| TrackParamsState {
                frame_period_ms,
                ..TrackParamsState::default()
            })
            .extra_curves
            .extend(curves);
    }

    let mut timeline = TimelineState {
        tracks: new_tracks,
        clips,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: 120.0,
        playhead_sec: 0.0,
        project_sec: project_end,
        params_by_root_track,
        project_scale_notes: vec![0, 2, 4, 5, 7, 9, 11],
        tempo_map: None,
        next_track_order: next_order,
        disabled_group_ids: HashSet::new(),
    };
    timeline.normalize_clip_takes();

    // Group clips with the same Reaper GROUP number
    for clip_ids in reaper_group_map.values() {
        timeline.group_clips(clip_ids);
    }

    Ok(ReaperImportResult {
        timeline,
        skipped_files,
        beats_per_bar: data
            .tempo
            .as_ref()
            .map(|t| t.beats_per_bar.clamp(1, 32))
            .unwrap_or(4),
        tempo_map: None,
    })
}

// ─── track hierarchy helpers ───

/// Computes the depth of each Reaper track from the ISBUS fields: `L[0] = 0`,
/// `L[i] = max(0, L[i-1] + isbus[i-1][1])`, `isbus[i][1]` = second ISBUS number of track i.
fn compute_track_depths(tracks: &[ReaperTrack]) -> Vec<i32> {
    let mut depths = Vec::with_capacity(tracks.len());
    let mut current_depth: i32 = 0;
    for track in tracks {
        depths.push(current_depth);
        let delta = track.isbus.get(1).copied().unwrap_or(0);
        current_depth = (current_depth + delta).max(0);
    }
    depths
}

/// Assigns each track its parent track ID from the depth and track ID lists, using a stack: for
/// depth D pop entries with depth >= D; the stack top is the parent (depth D-1).
fn compute_parent_ids(depths: &[i32], track_ids: &[String]) -> Vec<Option<String>> {
    let mut parent_ids = Vec::with_capacity(depths.len());
    // The stack stores (depth, track_index)
    let mut stack: Vec<(i32, usize)> = Vec::new();

    for (i, &depth) in depths.iter().enumerate() {
        // Pop entries with depth >= the current depth
        while let Some(&(d, _)) = stack.last() {
            if d >= depth {
                stack.pop();
            } else {
                break;
            }
        }
        let parent_id = stack.last().map(|&(_, idx)| track_ids[idx].clone());
        parent_ids.push(parent_id);
        stack.push((depth, i));
    }
    parent_ids
}

/// Converts the REAPER TEMPO line + TEMPOENVEX envelope into a HiFiShifter Tempo Map. Point
/// positions are seconds (time anchored); linear ramps (shape=0) are sampled into step points;
/// the time signature comes from the TEMPO line and the 4th envelope value (slowcurv packed);
/// scales are all "follow project scale" (None); `Some` only when a real change exists after 0.
fn build_tempo_map_from_reaper(
    data: &ReaperData,
    fallback_bpm: f64,
) -> Option<Vec<TempoPointData>> {
    let initial = data.tempo.as_ref();
    let initial_bpm = initial
        .map(|t| t.bpm)
        .unwrap_or(fallback_bpm)
        .clamp(10.0, 960.0);
    let initial_numerator = initial.map(|t| t.beats_per_bar).unwrap_or(4).clamp(1, 32);
    let initial_denominator = initial
        .map(|t| {
            if matches!(t.beat_note, 1 | 2 | 4 | 8 | 16 | 32) {
                t.beat_note
            } else {
                4
            }
        })
        .unwrap_or(4);

    let mut points: Vec<TempoPointData> = Vec::new();
    let mut push = |position_sec: f64, bpm: f64, numerator: u32, denominator: u32| {
        let position_sec = position_sec.max(0.0);
        if let Some(last) = points.last_mut() {
            if (last.position_sec - position_sec).abs() < 1e-6 {
                last.bpm = bpm;
                last.numerator = Some(numerator);
                last.denominator = Some(denominator);
                return;
            }
        }
        points.push(TempoPointData {
            id: format!("reaper_tp_{}", points.len()),
            position_sec,
            bpm,
            numerator: Some(numerator),
            denominator: Some(denominator),
            scale: None,
        });
    };

    push(0.0, initial_bpm, initial_numerator, initial_denominator);

    let envelope = data.tempo_envelope.as_ref()?;
    if envelope.points.is_empty() {
        return None;
    }

    let mut cur_numerator = initial_numerator;
    let mut cur_denominator = initial_denominator;

    for (i, pt) in envelope.points.iter().enumerate() {
        let bpm = pt.bpm.clamp(10.0, 960.0);
        if let Some(num) = pt.numerator {
            cur_numerator = num.clamp(1, 32);
        }
        if let Some(den) = pt.denominator {
            cur_denominator = den;
        }
        push(pt.position_sec, bpm, cur_numerator, cur_denominator);

        // Linear ramp (shape=0): tempo ramps to the next point, approximated by step points.
        if pt.shape == 0 {
            if let Some(next) = envelope.points.get(i + 1) {
                let next_bpm = next.bpm.clamp(10.0, 960.0);
                if (next_bpm - bpm).abs() > 0.5 && next.position_sec > pt.position_sec + 1e-6 {
                    const SAMPLES: usize = 4;
                    for k in 1..SAMPLES {
                        let t = pt.position_sec
                            + (next.position_sec - pt.position_sec) * (k as f64 / SAMPLES as f64);
                        let bpm_k = bpm + (next_bpm - bpm) * (k as f64 / SAMPLES as f64);
                        push(t, bpm_k, cur_numerator, cur_denominator);
                    }
                }
            }
        }
    }

    if points.len() > 1 {
        Some(points)
    } else {
        None
    }
}

/// Converts Reaper data with Track info into a complete TimelineState.
fn convert_reaper_data(
    data: ReaperData,
    base_dir: Option<&Path>,
    fallback_bpm: f64,
) -> Result<ReaperImportResult, String> {
    let mut hs_tracks: Vec<Track> = Vec::new();
    let mut hs_clips: Vec<Clip> = Vec::new();
    let mut skipped_files: Vec<String> = Vec::new();
    let mut track_order: i32 = 0;
    let mut reaper_group_map: HashMap<i32, Vec<String>> = HashMap::new();

    // track_id to pitch accumulator / take envelope promotion curve accumulator
    let mut pitch_data_by_track: std::collections::HashMap<String, Vec<PitchFrameAccumulator>> =
        std::collections::HashMap::new();
    let mut curves_by_track: std::collections::HashMap<String, CurveAccum> =
        std::collections::HashMap::new();
    // track_id to track envelope (vol, pan, mute gate), overwritten once total_frames is known
    let mut track_envs_by_track: std::collections::HashMap<
        String,
        (
            Option<ReaperEnvelope>,
            Option<ReaperEnvelope>,
            Option<ReaperEnvelope>,
        ),
    > = std::collections::HashMap::new();

    // BPM from the parsed TEMPO (else the fallback), needed by the later MIDI conversion
    let bpm = data.tempo.as_ref().map(|t| t.bpm).unwrap_or(fallback_bpm);
    // Tempo Map from TEMPO / TEMPOENVEX (Some only with a real change).
    let tempo_map = build_tempo_map_from_reaper(&data, fallback_bpm);

    // Pre-allocate UUIDs, compute depth and parent/child relations (two passes)
    let track_ids: Vec<String> = (0..data.tracks.len()).map(|_| new_track_id()).collect();
    let depths = compute_track_depths(&data.tracks);
    let parent_ids = compute_parent_ids(&depths, &track_ids);

    // Track envelope pre-check: under absolute envelope semantics an active VOLENV2 replaces the
    // track fader and PANENV2 the pan knob (the static pan constant curve is suppressed).
    let track_vol_envs: Vec<Option<ReaperEnvelope>> = data
        .tracks
        .iter()
        .map(|t| find_active_envelope(&t.envelopes, VOL_ENV_TYPES).cloned())
        .collect();
    let track_pan_envs: Vec<Option<ReaperEnvelope>> = data
        .tracks
        .iter()
        .map(|t| find_active_envelope(&t.envelopes, PAN_ENV_TYPES).cloned())
        .collect();
    let track_gate_envs: Vec<Option<ReaperEnvelope>> = data
        .tracks
        .iter()
        .map(|t| find_active_envelope(&t.envelopes, MUTE_ENV_TYPES).cloned())
        .collect();

    for (i, reaper_track) in data.tracks.iter().enumerate() {
        let track_id = &track_ids[i];
        // VOLENV2 active: the envelope replaces the fader, Track.volume is neutralised to 1.0 and
        // the whole envelope goes into the volume curve (no double application).
        let volume = if track_vol_envs[i].is_some() {
            1.0
        } else if !reaper_track.vol_pan.is_empty() {
            convert_volume(reaper_track.vol_pan[0])
        } else {
            0.9
        };
        let muted = reaper_track.mute_solo.first().copied().unwrap_or(0) != 0;
        let solo = reaper_track.mute_solo.get(1).copied().unwrap_or(0) != 0;

        hs_tracks.push(Track {
            id: track_id.clone(),
            name: if reaper_track.name.is_empty() {
                format!("Track {}", track_order + 1)
            } else {
                reaper_track.name.clone()
            },
            parent_id: parent_ids[i].clone(),
            order: track_order,
            muted,
            solo,
            volume,
            compose_enabled: false,
            pitch_analysis_algo: PitchAnalysisAlgo::default(),
            color: TRACK_COLORS[hs_tracks.len() % TRACK_COLORS.len()].to_string(),
        });

        let mut track_pitch_accum: Vec<PitchFrameAccumulator> = Vec::new();
        let mut track_curves_accum: CurveAccum = BTreeMap::new();

        for item in &reaper_track.items {
            process_item(
                item,
                track_id,
                base_dir,
                0.0, // no time offset for .rpp import
                &mut hs_clips,
                &mut skipped_files,
                &mut track_pitch_accum,
                &mut track_curves_accum,
                bpm,
                &mut reaper_group_map,
            );
        }

        // Track envelopes (absolute semantics, hold over the whole range) are staged and overwrite
        // the take promotion data once total_frames is known (see the overwrite section below).
        track_envs_by_track.insert(
            track_id.clone(),
            (
                track_vol_envs[i].clone(),
                track_pan_envs[i].clone(),
                track_gate_envs[i].clone(),
            ),
        );

        if !track_pitch_accum.is_empty() {
            pitch_data_by_track.insert(track_id.clone(), track_pitch_accum);
        }
        if !track_curves_accum.is_empty() {
            curves_by_track.insert(track_id.clone(), track_curves_accum);
        }

        track_order += 1;
    }

    // Compute the project length
    let project_end = hs_clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(32.0_f64, f64::max);

    // Build the pitch parameters
    let mut params_by_root_track: BTreeMap<String, TrackParamsState> = BTreeMap::new();
    let frame_period_ms = FRAME_PERIOD * 1000.0;
    let total_frames = ((project_end * 1000.0 / frame_period_ms).ceil() as usize).max(1);

    // Track envelopes take priority (absolute semantics, hold): overwrite take promotion data.
    // Points are project-absolute seconds, sampled over the track frame domain [0, project_end].
    for (track_id, (vol_env, pan_env, gate_env)) in &track_envs_by_track {
        if vol_env.is_none() && pan_env.is_none() && gate_env.is_none() {
            continue;
        }
        let accum = curves_by_track.entry(track_id.clone()).or_default();
        if let Some(env) = vol_env {
            overwrite_accum_span(
                accum,
                "volume",
                &reaper_env_points(env),
                0.0,
                project_end,
                0.0,
            );
        }
        if let Some(env) = pan_env {
            overwrite_accum_span(
                accum,
                "pan",
                &reaper_pan_env_points(env),
                0.0,
                project_end,
                0.0,
            );
        }
        if let Some(env) = gate_env {
            overwrite_accum_span(
                accum,
                MUTE_GATE_KEY,
                &reaper_env_points(env),
                0.0,
                project_end,
                0.0,
            );
        }
    }

    for track in &hs_tracks {
        if let Some(points) = pitch_data_by_track.get(&track.id) {
            if points.is_empty() {
                continue;
            }
            let offset_frames = build_pitch_frames(points, total_frames);

            // Record only when there is a non-zero offset
            if offset_frames.iter().any(|&v| v.abs() > 1e-6) {
                params_by_root_track.insert(
                    track.id.clone(),
                    TrackParamsState {
                        pitch_assembly_partial: false,
                        frame_period_ms,
                        pitch_orig: Vec::new(),
                        pitch_edit: Vec::new(),
                        pitch_edit_user_modified: false,
                        has_pitch_adjustment_active: false,
                        tension_orig: Vec::new(),
                        tension_edit: Vec::new(),
                        pitch_orig_key: None,
                        pitch_layout_key: None,
                        pending_pitch_offset: Some(offset_frames),
                        dyn_orig: Vec::new(),
                        dyn_orig_key: None,
                        dyn_orig_source_key: None,
                        extra_curves: Default::default(),
                        extra_params: Default::default(),
                        // An import starts a new track: no user-deleted parameter, no projected
                        // fingerprint, no wait for the original line; all three must be empty.
                        extra_params_removed: Default::default(),
                        pitch_projection_fingerprint: None,
                        pitch_orig_pending_since_ms: None,
                        param_block_edits: Default::default(),
                        param_block_view: None,
                    },
                );
            }
        }
    }

    // Take/track envelope promotion curves to extra_curves (MUTE gate multiplied into volume).
    for track in &hs_tracks {
        let Some(accum) = curves_by_track.get(&track.id) else {
            continue;
        };
        let curves = build_extra_curves_from_accum(accum, total_frames);
        if curves.is_empty() {
            continue;
        }
        let entry = params_by_root_track
            .entry(track.id.clone())
            .or_insert_with(|| TrackParamsState {
                frame_period_ms,
                ..TrackParamsState::default()
            });
        entry.extra_curves.extend(curves);
    }

    // REAPER track pan (second VOLPAN value) is imported as a common pan curve; the sign is
    // flipped once at this boundary (REAPER and HiFiShifter are opposite). Volume (first VOLPAN
    // value) is already imported as Track.volume. An active PANENV2 replaces the pan knob (the
    // static pan constant curve is suppressed; the dynamic curve was written above).
    for (i, reaper_track) in data.tracks.iter().enumerate() {
        if track_pan_envs[i].is_some() {
            continue;
        }
        let pan = crate::interchange::reaper::pan::reaper_pan_to_hifi(
            reaper_track.vol_pan.get(1).copied().unwrap_or(0.0),
        );
        if !(pan.is_finite() && pan.abs() > 1e-9) {
            continue;
        }
        let Some(track_id) = track_ids.get(i) else {
            continue;
        };
        let entry = params_by_root_track
            .entry(track_id.clone())
            .or_insert_with(|| TrackParamsState {
                frame_period_ms,
                ..TrackParamsState::default()
            });
        let pan_curve = entry
            .extra_curves
            .entry("pan".to_string())
            .or_insert_with(|| vec![0.0f32; total_frames]);
        pan_curve.resize(total_frames, 0.0);
        pan_curve.fill(pan as f32);
    }

    let mut timeline = TimelineState {
        tracks: hs_tracks,
        clips: hs_clips,
        selected_track_id: None,
        selected_clip_id: None,
        bpm,
        playhead_sec: 0.0,
        project_sec: project_end,
        params_by_root_track,
        project_scale_notes: vec![0, 2, 4, 5, 7, 9, 11],
        tempo_map: tempo_map.clone(),
        next_track_order: track_order,
        disabled_group_ids: HashSet::new(),
    };
    timeline.normalize_clip_takes();

    // Group clips with the same Reaper GROUP number
    for clip_ids in reaper_group_map.values() {
        timeline.group_clips(clip_ids);
    }

    Ok(ReaperImportResult {
        timeline,
        skipped_files,
        beats_per_bar: data
            .tempo
            .as_ref()
            .map(|t| t.beats_per_bar.clamp(1, 32))
            .unwrap_or(4),
        tempo_map,
    })
}

// ─── item processing ───

#[derive(Default, Clone, Copy)]
struct PitchFrameAccumulator {
    sum: f64,
    weight: f64,
}

/// Processes one Reaper Item into one or more HiFiShifter Clips.
///
/// `time_offset`: time offset aligning clipboard data to the cursor; 0 for .rpp import.
///
/// `pitch_accum` / `curves_accum`: pitch offsets and VOL/PAN/MUTE envelope promotion data of the
/// active take (accumulated per target track, turned into frame curves at build time).
fn process_item(
    item: &ReaperItem,
    track_id: &str,
    base_dir: Option<&Path>,
    time_offset: f64,
    clips: &mut Vec<Clip>,
    skipped_files: &mut Vec<String>,
    pitch_accum: &mut Vec<PitchFrameAccumulator>,
    curves_accum: &mut BTreeMap<String, Vec<CurveFrameAccumulator>>,
    project_bpm: f64,
    reaper_group_map: &mut HashMap<i32, Vec<String>>,
) {
    let take = item.active_take();

    // Check the MIDI source
    if let Some(ref src) = take.source {
        if src.source_type.eq_ignore_ascii_case("MIDI") {
            // A mixed-take item (MIDI active + audio inactive) imports only the active take; the
            // limitation is logged explicitly.
            if !item.takes.is_empty() {
                log::warn!(
                    "reaper_import: item at {} has {} non-active take(s) dropped (mixed MIDI/audio takes are not fully supported yet)",
                    item.position, item.takes.len()
                );
            }
            // Envelopes of MIDI takes are not consumed (v1 boundary): pitch lines depend on audio
            // analysis (pitch_orig), which a MIDI take lacks.
            if let Some(ref midi_data) = src.midi_source {
                process_midi_item(
                    item,
                    take,
                    track_id,
                    time_offset,
                    midi_data,
                    project_bpm,
                    clips,
                    reaper_group_map,
                );
            }
            return; // MIDI item handled or skipped (empty MIDI)
        }
    }

    // Get the audio file path
    let raw_path = match &take.source {
        Some(src) => src.resolved_path().to_string(),
        None => return,
    };
    if raw_path.is_empty() {
        return;
    }

    // A relative path with a base_dir is joined to an absolute path
    let audio_path = resolve_path(&raw_path, base_dir);

    // Check format support; unsupported takes stay in the Clip (silent after switching), like
    // REAPER mute/empty takes.
    let source_readable =
        !raw_path.is_empty() && is_audio_supported(&audio_path) && Path::new(&audio_path).exists();

    // Read audio file info: only header/codec params (duration, sample rate), no waveform_preview
    // (avoids a full decode); the frontend lazily loads waveform data through the waveform API.
    let audio_info = if source_readable {
        try_read_audio_header_only(Path::new(&audio_path))
    } else {
        None
    };
    if !source_readable || audio_info.is_none() {
        skipped_files.push(raw_path.clone());
    }
    let duration_sec = audio_info.as_ref().map(|info| info.duration_sec);
    let duration_frames = audio_info.as_ref().map(|info| info.total_frames);
    let source_sr = audio_info.as_ref().map(|info| info.sample_rate);
    // Source channel count (from the header probe; 0 = unknown, None).
    let source_channels_hdr: Option<u16> = audio_info
        .as_ref()
        .map(|info| info.channels)
        .filter(|c| *c > 0);
    // Channel mode of the active take (raw REAPER CHANMODE value).
    let active_take_chan_mode = take.chan_mode;

    // Get the take parameters
    let raw_play_rate = take.play_rate.first().copied().unwrap_or(1.0);
    let source_section_reversed = take
        .source
        .as_ref()
        .is_some_and(|src| crate::take_geometry::section_mode_reversed(src.section_mode));
    let item_reversed = raw_play_rate < 0.0 || source_section_reversed;
    let play_rate = raw_play_rate.abs().max(0.01);
    let item_pitch_semitones = take.play_rate.get(2).copied().unwrap_or(0.0); // overall pitch offset
                                                                              // VOLENV replaces the
                                                                              // volume knob
    let take_volume_overridden = take_volume_envelope_active(take);
    let take_gain = take_linear_gain(item, take, take_volume_overridden);
    let item_muted = item.mute.first().copied().unwrap_or(0) != 0;
    // LOOP flag: explicit REAPER value wins; when missing (very old projects / third-party
    // generators) fall back to the "enable loop for new audio blocks" setting.
    let item_loop = if item.has_loop_token {
        item.is_loop
    } else {
        config::loop_new_clips_default()
    };
    let s_offs = take.s_offs; // source offset (seconds)

    // Defensive clamp: extreme POSITION/LENGTH of a corrupt RPP must not reach downstream frame
    // vector allocation.
    let item_pos = clamp_import_position(item.position);
    let item_length = clamp_import_length(item.length);
    let (manual_fade_in_sec, manual_fade_out_sec, auto_fade_in_sec, auto_fade_out_sec) =
        effective_item_fades(item, take, item_length.max(0.0));
    // Shape/curvature use the same take-vs-item priority as the length.
    let (fade_in_shape, fade_in_dir) = if reaper_fade_effective_length_sec(&take.fade_in) > 1e-9 {
        reaper_fade_shape_dir(&take.fade_in)
    } else {
        reaper_fade_shape_dir(&item.fade_in)
    };
    let (fade_out_shape, fade_out_dir) = if reaper_fade_effective_length_sec(&take.fade_out) > 1e-9
    {
        reaper_fade_shape_dir(&take.fade_out)
    } else {
        reaper_fade_shape_dir(&item.fade_out)
    };

    // Envelopes of the active take only (item-level envelope = default take's). Time base: take
    // media time u, mapped to the item timeline by take_env_u_to_item_time.
    let take_envs = item.active_take_envelopes();
    let pitch_envelope = find_active_envelope(take_envs, PITCH_ENV_TYPES);
    let take_vol_env = if take_volume_overridden {
        find_active_envelope(take_envs, VOL_ENV_TYPES)
    } else {
        None
    };
    let take_pan_env = find_active_envelope(take_envs, PAN_ENV_TYPES);
    let take_mute_env = find_active_envelope(take_envs, MUTE_ENV_TYPES);

    // ─── Stretch markers ───
    // Markers are a Take property (markers first, Item cut after). Segments map from all markers
    // as anchors and are cut by the item window; reversed takes mirror marker source coordinates
    // back to original media coordinates. Without media duration fall back to the single clip
    // path with an explicit warning.
    if item_reversed
        && !item.stretch_markers.is_empty()
        && !duration_sec.is_some_and(|d| d.is_finite() && d > 0.0)
    {
        log::warn!(
            "reaper_import: reversed item at {} has {} stretch marker(s) but media duration is unknown; ignoring markers",
            item.position,
            item.stretch_markers.len()
        );
    }
    let segments = stretch_segments_full_cover(
        &item.stretch_markers,
        s_offs,
        play_rate,
        item_length,
        duration_sec,
        item_reversed,
    );

    if !segments.is_empty() {
        // With stretch markers: split into segments. v4 boundary: the split path expands only the
        // active take, other takes are dropped; warn explicitly.
        if !item.takes.is_empty() {
            log::warn!(
                "reaper_import: item at {} has {} non-active take(s) dropped (stretch-marker items import the active take only)",
                item.position, item.takes.len()
            );
        }
        // effective rate = segment_avg_rate * item_play_rate (source consumption rate)
        let seg_count = segments.len();
        let mut segment_clip_indices: Vec<usize> = Vec::with_capacity(seg_count);
        let mut segment_actual_pre_tl: Vec<f64> = Vec::with_capacity(seg_count);
        let mut segment_actual_post_tl: Vec<f64> = Vec::with_capacity(seg_count);
        let seg_timeline_durations: Vec<f64> = segments
            .iter()
            .map(|seg| (seg.offset_length() / play_rate).max(0.001))
            .collect();
        let mut current_timeline_pos = item_pos + time_offset;

        for (seg_idx, seg) in segments.iter().enumerate() {
            let seg_avg_rate = seg.velocity_average().max(0.01);
            let effective_rate = seg_avg_rate * play_rate;
            let seg_timeline_duration = seg_timeline_durations[seg_idx];

            // Segment overlap and fades (overlap reaches into neighbouring content)
            let want_pre = if seg_idx > 0 {
                segment_overlap_sec(seg_timeline_durations[seg_idx - 1], seg_timeline_duration)
            } else {
                0.0
            };
            let want_post = if seg_idx + 1 < seg_count {
                segment_overlap_sec(seg_timeline_duration, seg_timeline_durations[seg_idx + 1])
            } else {
                0.0
            };
            let actual_pre_src = want_pre * effective_rate;
            let actual_post_src = want_post * effective_rate;
            let actual_pre_tl = actual_pre_src / effective_rate;
            let actual_post_tl = actual_post_src / effective_rate;

            // Segment source window from the marker mapping (original media coordinates,
            // start <= end). Reversed segment: the source position decreases from end to start;
            // pre overlap lies beyond the window's high end, post the opposite.
            let (clip_src_start, clip_src_end) = if item_reversed {
                (
                    seg.src_start - actual_post_src,
                    (seg.src_end + actual_pre_src).max(seg.src_start - actual_post_src),
                )
            } else {
                (
                    seg.src_start - actual_pre_src,
                    (seg.src_end + actual_post_src).max(seg.src_start - actual_pre_src),
                )
            };
            let clip_start = current_timeline_pos - actual_pre_tl;
            let clip_length = (seg_timeline_duration + actual_pre_tl + actual_post_tl).max(0.001);

            let clip_name = clip_name_from_path(&audio_path);
            let clip_id = new_clip_id();
            let clip_index = clips.len();

            clips.push({
                let mut clip = Clip::default();
                clip.set_content_id(None);
                clip.loop_period_sec = None;
                clip.takes = vec![];
                clip.active_take_id = None;
                clip.id = clip_id.clone();
                clip.group_id = None;
                clip.track_id = track_id.to_string();
                clip.name = if seg_count > 1 {
                    format!("{} ({})", clip_name, seg_idx + 1)
                } else {
                    clip_name
                };
                clip.start_sec = clip_start;
                clip.length_sec = clip_length;
                clip.color = clip_color();
                clip.set_source_path(Some(audio_path.clone()));
                clip.set_source_path_relative(None);
                clip.set_duration_sec(duration_sec);
                clip.set_duration_frames(duration_frames);
                clip.set_source_sample_rate(source_sr);
                clip.set_source_file_mtime(None);
                clip.set_source_file_size(None);
                clip.set_source_file_fingerprint(None);
                clip.set_waveform_preview(None);
                clip.set_pitch_range(Some(PitchRange {
                    min: -24.0,
                    max: 24.0,
                }));
                clip.set_gain(convert_volume(take_gain));
                clip.clip_gain = convert_volume(item_trim_gain(item));
                clip.muted = item_muted;
                // Left-extended REAPER items: a negative SOFFS stays as leading silence (engine,
                // offline render and pitch analysis support negative source_start_sec).
                clip.set_source_start_sec(clip_src_start);
                clip.set_source_end_sec(clip_src_end);
                clip.set_playback_rate((effective_rate as f32).clamp(0.1, 10.0));
                clip.clip_playback_rate = 1.0;
                clip.set_reversed(item_reversed);
                // Channel mode of the active take (REAPER CHANMODE to our 0..=4).
                clip.set_channel_mode(
                    channel_mode::TakeChannelMode::from_reaper_chanmode(take.chan_mode).raw(),
                );
                clip.set_source_channels(source_channels_hdr);
                clip.set_loop_enabled(item_loop);
                // REAPER SNAPOFFS = offset from the item start (project seconds); stretch splits
                // only put it on the first segment; out-of-range is clamped to the segment length.
                clip.snap_offset_sec = if seg_idx == 0 {
                    item.snap_offs.max(0.0).min(clip_length.max(0.0))
                } else {
                    0.0
                };
                clip.fade_in_sec = 0.0;
                clip.fade_out_sec = 0.0;
                clip.fade_in_shape = 0.0;
                clip.fade_out_shape = 0.0;
                clip.fade_in_dir = 0.0;
                clip.fade_out_dir = 0.0;
                clip.fade_in_s = 0.0;
                clip.fade_out_s = 0.0;
                clip.fade_in_curve = String::new();
                clip.fade_out_curve = String::new();
                clip.auto_fade_in_sec = 0.0;
                clip.auto_fade_out_sec = 0.0;
                clip.extra_curves = None;
                clip.extra_params = None;
                clip.formant_morph = None;
                clip.set_midi_note_data(None);
                clip.set_midi_fill_gaps(false);
                clip
            });
            if let Some(gid) = item.group_id {
                reaper_group_map.entry(gid).or_default().push(clip_id);
            }
            segment_clip_indices.push(clip_index);
            segment_actual_pre_tl.push(actual_pre_tl);
            segment_actual_post_tl.push(actual_post_tl);

            current_timeline_pos += seg_timeline_duration;
        }

        for seg_idx in 0..seg_count {
            let clip_idx = segment_clip_indices[seg_idx];
            let Some(clip) = clips.get_mut(clip_idx) else {
                continue;
            };

            let fade_in_sec = if seg_idx > 0 {
                (segment_actual_pre_tl[seg_idx] + segment_actual_post_tl[seg_idx - 1])
                    .min(clip.length_sec.max(0.0))
            } else {
                manual_fade_in_sec.min(clip.length_sec.max(0.0))
            };
            let fade_out_sec = if seg_idx + 1 < seg_count {
                (segment_actual_post_tl[seg_idx] + segment_actual_pre_tl[seg_idx + 1])
                    .min(clip.length_sec.max(0.0))
            } else {
                manual_fade_out_sec.min(clip.length_sec.max(0.0))
            };

            // Fades between segments are linear (REAPER default); item ends keep the imported shape
            let fade_in_shape = if seg_idx == 0 {
                Some(fade_in_shape)
            } else {
                None
            };
            let fade_out_shape = if seg_idx + 1 == seg_count {
                Some(fade_out_shape)
            } else {
                None
            };

            clip.fade_in_sec = fade_in_sec;
            clip.fade_out_sec = fade_out_sec;
            if let Some(shape) = fade_in_shape {
                clip.fade_in_shape = shape;
                clip.fade_in_dir = fade_in_dir;
            } else {
                clip.fade_in_shape = 0.0;
                clip.fade_in_dir = 0.0;
            }
            if let Some(shape) = fade_out_shape {
                clip.fade_out_shape = shape;
                clip.fade_out_dir = fade_out_dir;
            } else {
                clip.fade_out_shape = 0.0;
                clip.fade_out_dir = 0.0;
            }

            // Item head/tail fades: manual length into fade_* (REAPER index 1), auto crossfade
            // length into auto_fade_* (index 2, auto mark only); synthetic fades stay manual.
            if seg_idx == 0 {
                clip.auto_fade_in_sec = auto_fade_in_sec.min(clip.length_sec.max(0.0));
            }
            if seg_idx + 1 == seg_count {
                clip.auto_fade_out_sec = auto_fade_out_sec.min(clip.length_sec.max(0.0));
            }
        }
    } else {
        // No stretch markers: use the take's play_rate. The window also comes from the shared
        // solver (`take_geometry`), so both import paths cannot diverge.
        let effective_rate = play_rate;
        let geometry = take_geometry(take, item_length, duration_sec, item_reversed, item_loop);
        let window = match geometry.forward_source_window() {
            Some(window) => window,
            None => {
                // Same degradation contract as build_audio_clip_take: reverse + unreadable media
                // duration keeps host mirror coordinates, window [SOFFS, SOFFS + consumed].
                ForwardWindow::new(
                    take.s_offs.max(0.0),
                    take.s_offs.max(0.0) + geometry.consumed_sec(),
                )
                .unwrap_or_else(|| ForwardWindow::new(0.0, 0.0).expect("0..0 is always a window"))
            }
        };
        let (source_start, source_end) = (window.start(), window.end());
        // Build all takes (default + explicit TAKE blocks); the active one follows the selection
        let mut hs_takes: Vec<crate::state::ClipTake> = Vec::new();
        for reaper_take in std::iter::once(&item.default_take).chain(item.takes.iter()) {
            hs_takes.push(build_audio_clip_take(
                item,
                reaper_take,
                base_dir,
                skipped_files,
            ));
        }
        if hs_takes.is_empty() {
            hs_takes.push(build_audio_clip_take(item, take, base_dir, skipped_files));
        }
        let active_take_idx = reaper_active_take_index(item).min(hs_takes.len() - 1);
        let active_take_id = Some(hs_takes[active_take_idx].id.clone());
        let clip_name = if hs_takes[active_take_idx].name.trim().is_empty() {
            clip_name_from_path(&audio_path)
        } else {
            hs_takes[active_take_idx].name.clone()
        };
        // Envelopes of inactive takes do not enter ClipTake (v4 boundary): traced, not lost.
        let dropped_take_envs: usize = (if active_take_idx != 0 {
            item.default_take.envelopes.len()
        } else {
            0
        }) + item
            .takes
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx + 1 != active_take_idx)
            .map(|(_, t)| t.envelopes.len())
            .sum::<usize>();
        if dropped_take_envs > 0 {
            log::warn!(
                "reaper_import: item at {} drops {dropped_take_envs} envelope(s) on non-active take(s) (ClipTake has no envelope container yet)",
                item.position
            );
        }
        let clip_id = new_clip_id();
        let clip_start = item_pos + time_offset;

        let mut clip = {
            let mut clip = Clip::default();
            clip.set_content_id(None);
            clip.loop_period_sec = None;
            clip.takes = hs_takes;
            clip.active_take_id = active_take_id;
            clip.id = clip_id.clone();
            clip.group_id = None;
            clip.track_id = track_id.to_string();
            clip.name = clip_name;
            clip.start_sec = clip_start;
            clip.length_sec = item_length;
            clip.color = clip_color();
            clip.set_source_path(Some(audio_path.clone()));
            clip.set_source_path_relative(None);
            clip.set_duration_sec(duration_sec);
            clip.set_duration_frames(duration_frames);
            clip.set_source_sample_rate(source_sr);
            clip.set_source_file_mtime(None);
            clip.set_source_file_size(None);
            clip.set_source_file_fingerprint(None);
            clip.set_waveform_preview(None);
            clip.set_pitch_range(Some(PitchRange {
                min: -24.0,
                max: 24.0,
            }));
            clip.set_gain(convert_volume(take_gain));
            clip.clip_gain = convert_volume(item_trim_gain(item));
            clip.muted = item_muted;
            // Left-extended REAPER items: a negative SOFFS stays as leading silence.
            clip.set_source_start_sec(source_start);
            clip.set_source_end_sec(source_end);
            clip.set_playback_rate((effective_rate as f32).clamp(0.1, 10.0));
            clip.clip_playback_rate = 1.0;
            clip.set_reversed(item_reversed);
            // Placeholder channel mode: sync_take_from_flat writes this projection back to the
            // active take, so use the active take's real value, not 0.
            clip.set_channel_mode(
                channel_mode::TakeChannelMode::from_reaper_chanmode(active_take_chan_mode).raw(),
            );
            clip.set_source_channels(source_channels_hdr);
            clip.set_loop_enabled(item_loop);
            // REAPER SNAPOFFS: offset from the item start, clamped to the Clip length.
            clip.snap_offset_sec = item.snap_offs.max(0.0).min(item_length.max(0.0));
            // Manual fade length into fade_* (REAPER index 1), auto crossfade length into
            // auto_fade_* (index 2); after a split the manual value is restored correctly.
            clip.fade_in_sec = manual_fade_in_sec;
            clip.fade_out_sec = manual_fade_out_sec;
            clip.fade_in_shape = fade_in_shape;
            clip.fade_out_shape = fade_out_shape;
            clip.fade_in_dir = fade_in_dir;
            clip.fade_out_dir = fade_out_dir;
            // RPP carries only the old axis (`D_FADE*DIR`); S parameters of the new axis are
            // filled with 0 (same as the standalone app's "no such axis").
            clip.fade_in_s = 0.0;
            clip.fade_out_s = 0.0;
            clip.fade_in_curve = String::new();
            clip.fade_out_curve = String::new();
            clip.auto_fade_in_sec = auto_fade_in_sec;
            clip.auto_fade_out_sec = auto_fade_out_sec;
            clip.extra_curves = None;
            clip.extra_params = None;
            clip.formant_morph = None;
            clip.set_midi_note_data(None);
            clip.set_midi_fill_gaps(false);
            clip
        };
        // The active take's projection is written back from the existing computation.
        clip.sync_take_from_flat();
        clips.push(clip);

        if let Some(gid) = item.group_id {
            reaper_group_map.entry(gid).or_default().push(clip_id);
        }
    }

    // ─── write take envelope promotion data (pitch / volume / pan / mute gate) ───
    // Pitch and envelopes share the global u-t affine map (take rate, see the single conversion
    // point in reaper_parser), independent of stretch segments; frame range = item timeline span.
    write_take_envelope_frames(
        pitch_accum,
        curves_accum,
        item_pos + time_offset,
        item_length,
        play_rate,
        item_pitch_semitones,
        pitch_envelope,
        take_vol_env,
        take_pan_env,
        take_mute_env,
    );
}

// ─── envelope type matching and sampling ───

pub(crate) const PITCH_ENV_TYPES: &[&str] = &["PITCHENV"];
pub(crate) const VOL_ENV_TYPES: &[&str] = &["VOLENV", "VOLENV2"];
pub(crate) const PAN_ENV_TYPES: &[&str] = &["PANENV", "PANENV2"];
pub(crate) const MUTE_ENV_TYPES: &[&str] = &["MUTEENV", "MUTEENV2"];

/// Curve key: mute gate (internal key, multiplied into volume at build time, then stripped).
const MUTE_GATE_KEY: &str = "@mute_gate";

fn env_type_matches(env_type: &str, kinds: &[&str]) -> bool {
    kinds.iter().any(|k| env_type.eq_ignore_ascii_case(k))
}

/// `ACT` first-value check (default 1 = active; clipboard ENVSEG segments often lack an ACT line).
fn envelope_is_active(env: &ReaperEnvelope) -> bool {
    env.act.first().copied().unwrap_or(1) != 0
}

/// Finds the first envelope that is type-matching + active + has points. Only exact type aliases
/// match (ENVSEG is a clipboard segment block name, not a pitch envelope).
fn find_active_envelope<'a>(
    envs: &'a [ReaperEnvelope],
    kinds: &[&str],
) -> Option<&'a ReaperEnvelope> {
    envs.iter().find(|env| {
        env_type_matches(&env.env_type, kinds) && envelope_is_active(env) && !env.points.is_empty()
    })
}

/// Preprocesses envelope PT lines into (position, value, shape) triples sorted by position.
pub(crate) fn reaper_env_points(env: &ReaperEnvelope) -> Vec<(f64, f64, i32)> {
    let mut points: Vec<(f64, f64, i32)> = env
        .points
        .iter()
        .filter(|pt| pt.len() >= 2)
        .filter(|pt| pt[0].is_finite() && pt[1].is_finite())
        .map(|pt| (pt[0], pt[1], pt.get(2).copied().unwrap_or(0.0) as i32))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points
}

/// Pan envelope points: generic reaper_env_points first, then the sign is flipped at the REAPER
/// boundary. Pan only; volume / MUTE envelopes must not pass here.
fn reaper_pan_env_points(env: &ReaperEnvelope) -> Vec<(f64, f64, i32)> {
    reaper_env_points(env)
        .into_iter()
        .map(|(t, v, s)| (t, crate::interchange::reaper::pan::reaper_pan_to_hifi(v), s))
        .collect()
}

/// REAPER envelope sampling: shape=1 (square) holds as steps, other shapes are linear
/// approximations; before the first / after the last point REAPER hold semantics continue the
/// first/last value. Boundary: segments are `pos <= t`, so a t exactly on a point takes its value.
pub(crate) fn sample_reaper_envelope(points: &[(f64, f64, i32)], t: f64) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let idx = points.partition_point(|p| p.0 <= t);
    if idx == 0 {
        return Some(points[0].1);
    }
    if idx == points.len() {
        return Some(points[points.len() - 1].1);
    }
    let (t0, v0, shape0) = points[idx - 1];
    let (t1, v1, _) = points[idx];
    if shape0 == 1 || (t1 - t0).abs() < 1e-12 {
        return Some(v0);
    }
    let frac = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    Some(v0 + (v1 - v0) * frac)
}

// ─── curve frame accumulator ───

#[derive(Default, Clone, Copy)]
pub(crate) struct CurveFrameAccumulator {
    sum: f64,
    weight: f64,
}

type CurveAccum = BTreeMap<String, Vec<CurveFrameAccumulator>>;

/// Overwrites the accumulator frames with the envelope samples in [start_sec, end_sec]
/// (weight=1). Priority: track envelopes / ENVSEG segments overwrite take promotion data.
fn overwrite_accum_span(
    accum: &mut CurveAccum,
    key: &str,
    points: &[(f64, f64, i32)],
    span_start_sec: f64,
    span_end_sec: f64,
    // Offset of point coordinates to sampling time (0: track envelopes; segment start: ENVSEG)
    env_time_origin: f64,
) {
    if points.is_empty() || span_end_sec <= span_start_sec {
        return;
    }
    let start_frame = clamp_import_frame(span_start_sec);
    let end_frame =
        ((span_end_sec / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    let entry = accum.entry(key.to_string()).or_default();
    for frame_idx in start_frame..=end_frame {
        let t = frame_idx as f64 * FRAME_PERIOD;
        if t < span_start_sec || t > span_end_sec {
            continue;
        }
        let Some(value) = sample_reaper_envelope(points, t - env_time_origin) else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, CurveFrameAccumulator::default());
        }
        entry[frame_idx] = CurveFrameAccumulator {
            sum: value,
            weight: 1.0,
        };
    }
}

// ─── take envelope promotion writes ───

/// Writes the active take's envelopes into the frame accumulators (pitch offset + volume/pan/mute
/// gate). Mapping u = (t - item_start) x take_rate (global affine, independent of stretch
/// segments); pitch = static offset + PITCHENV sample (semitones, additive).
fn write_take_envelope_frames(
    pitch_accum: &mut Vec<PitchFrameAccumulator>,
    curves_accum: &mut CurveAccum,
    item_start_tl: f64,
    item_length_tl: f64,
    take_rate: f64,
    static_pitch_semitones: f64,
    pitch_env: Option<&ReaperEnvelope>,
    vol_env: Option<&ReaperEnvelope>,
    pan_env: Option<&ReaperEnvelope>,
    mute_env: Option<&ReaperEnvelope>,
) {
    let item_end_tl = item_start_tl + item_length_tl.max(0.0);
    let has_pitch_shift = static_pitch_semitones.abs() > 1e-6;
    let pitch_points = pitch_env.map(reaper_env_points);
    let has_pitch_env = pitch_points.as_ref().is_some_and(|p| !p.is_empty());

    if has_pitch_shift || has_pitch_env {
        let static_semitones = static_pitch_semitones;
        for (frame_idx, entry) in pitch_frame_span(pitch_accum, item_start_tl, item_end_tl) {
            let t = frame_idx as f64 * FRAME_PERIOD;
            let time_in_item = t - item_start_tl;
            if time_in_item < 0.0 || time_in_item > item_length_tl.max(0.0) {
                continue;
            }
            let u = item_time_to_take_env_u(time_in_item, take_rate);
            let mut offset = static_semitones;
            if let Some(points) = pitch_points.as_ref() {
                if let Some(v) = sample_reaper_envelope(points, u) {
                    offset += v;
                }
            }
            entry.sum += offset;
            entry.weight += 1.0;
        }
    }

    let (vol_points, pan_points, gate_points) = (
        vol_env.map(reaper_env_points),
        pan_env.map(reaper_pan_env_points),
        mute_env.map(reaper_env_points),
    );
    if let Some(points) = vol_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, "volume"),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
    if let Some(points) = pan_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, "pan"),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
    if let Some(points) = gate_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, MUTE_GATE_KEY),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
}

/// Iterates the frames covered by [start, end] (grows automatically), yielding (frame index,
/// mutable slot). Iterates the target sub-slice directly: filtering the whole accumulator per
/// item was O(items x project frames).
fn pitch_frame_span<'a>(
    accum: &'a mut Vec<PitchFrameAccumulator>,
    start_sec: f64,
    end_sec: f64,
) -> impl Iterator<Item = (usize, &'a mut PitchFrameAccumulator)> + 'a {
    let start_frame = clamp_import_frame(start_sec);
    let end_frame = ((end_sec / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    let end_frame = end_frame.max(start_frame);
    if end_frame >= accum.len() {
        accum.resize(end_frame + 1, PitchFrameAccumulator::default());
    }
    accum[start_frame..=end_frame]
        .iter_mut()
        .enumerate()
        .map(move |(i, slot)| (i + start_frame, slot))
}

/// Accumulates take envelopes into frames by the u-t mapping (value = envelope sample at u).
fn accumulate_take_env(
    entry: &mut Vec<CurveFrameAccumulator>,
    points: &[(f64, f64, i32)],
    item_start_tl: f64,
    item_end_tl: f64,
    take_rate: f64,
) {
    let start_frame = clamp_import_frame(item_start_tl);
    let end_frame =
        ((item_end_tl / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    for frame_idx in start_frame..=end_frame {
        let t = frame_idx as f64 * FRAME_PERIOD;
        let time_in_item = t - item_start_tl;
        if time_in_item < 0.0
            || (item_end_tl > item_start_tl && time_in_item > item_end_tl - item_start_tl)
        {
            continue;
        }
        let u = item_time_to_take_env_u(time_in_item, take_rate);
        let Some(value) = sample_reaper_envelope(points, u) else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, CurveFrameAccumulator::default());
        }
        let slot = &mut entry[frame_idx];
        slot.sum += value;
        slot.weight += 1.0;
    }
}

fn accum_for<'a>(accum: &'a mut CurveAccum, key: &str) -> &'a mut Vec<CurveFrameAccumulator> {
    accum.entry(key.to_string()).or_default()
}

/// Builds `extra_curves` from the accumulator (mute gate multiplied in; all-default pruned).
pub(crate) fn build_extra_curves_from_accum(
    curves_accum: &CurveAccum,
    total_frames: usize,
) -> BTreeMap<String, Vec<f32>> {
    let mut out = BTreeMap::new();
    let vol = curves_accum.get("volume");
    let gate = curves_accum.get(MUTE_GATE_KEY);
    let has_vol = vol.is_some_and(|v| v.iter().any(|a| a.weight > 0.0));
    let has_gate = gate.is_some_and(|v| v.iter().any(|a| a.weight > 0.0));
    if has_vol || has_gate {
        let mut curve = Vec::with_capacity(total_frames);
        let mut non_default = false;
        for idx in 0..total_frames {
            let mut value = 1.0f64;
            if has_vol {
                if let Some(slot) = vol.and_then(|v| v.get(idx)) {
                    if slot.weight > 0.0 {
                        value = slot.sum / slot.weight;
                    }
                }
            }
            if has_gate {
                if let Some(slot) = gate.and_then(|g| g.get(idx)) {
                    if slot.weight > 0.0 {
                        value *= (slot.sum / slot.weight).clamp(0.0, 1.0);
                    }
                }
            }
            let value = gain::clamp_gain(value as f32);
            if (value - 1.0).abs() > 1e-6 {
                non_default = true;
            }
            curve.push(value);
        }
        if non_default {
            out.insert("volume".to_string(), curve);
        }
    }
    if let Some(pan) = curves_accum.get("pan") {
        if pan.iter().any(|a| a.weight > 0.0) {
            let mut curve = Vec::with_capacity(total_frames);
            let mut non_default = false;
            for idx in 0..total_frames {
                let value = match pan.get(idx) {
                    Some(slot) if slot.weight > 0.0 => (slot.sum / slot.weight) as f32,
                    _ => 0.0,
                };
                let value = value.clamp(-1.0, 1.0);
                if value.abs() > 1e-6 {
                    non_default = true;
                }
                curve.push(value);
            }
            if non_default {
                out.insert("pan".to_string(), curve);
            }
        }
    }
    out
}

/// Builds the pitch_edit frame array from the accumulator; values are semitone offsets added to
/// pitch_orig after pitch analysis.
fn build_pitch_frames(accum: &[PitchFrameAccumulator], total_frames: usize) -> Vec<f32> {
    let mut frames = vec![0.0f32; total_frames];
    for (idx, acc) in accum.iter().enumerate() {
        if idx < total_frames && acc.weight > 0.0 {
            frames[idx] = (acc.sum / acc.weight) as f32;
        }
    }
    frames
}

// ─── helpers ───

fn clip_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Audio")
        .to_string()
}

fn resolve_path(raw_path: &str, base_dir: Option<&Path>) -> String {
    let p = Path::new(raw_path);
    // Cross-platform absolute paths must pass unchanged: an RPP may come from another platform
    // (see `import_paths`).
    if crate::interchange::paths::is_cross_platform_absolute(raw_path) {
        return raw_path.to_string();
    }
    if let Some(dir) = base_dir {
        let resolved = dir.join(p);
        return crate::interchange::paths::normalize_import_path(&resolved)
            .to_string_lossy()
            .to_string();
    }
    raw_path.to_string()
}

// ─── MIDI conversion helpers ───

fn midi_ticks_to_seconds(ticks: u64, ticks_per_qn: u32, bpm: f64) -> f64 {
    if ticks_per_qn == 0 || bpm <= 0.0 {
        return 0.0;
    }
    ticks as f64 / ticks_per_qn as f64 * (60.0 / bpm)
}

fn resolve_midi_bpm(midi_source: &ReaperMidiSourceData, project_bpm: f64) -> f64 {
    if let Some(ref igntempo) = midi_source.igntempo {
        if igntempo.ignore_project {
            return igntempo.tempo.max(1.0);
        }
    }
    project_bpm.max(1.0)
}

fn reaper_midi_events_to_notes(
    events: &[ReaperMidiEvent],
    ticks_per_qn: u32,
    bpm: f64,
) -> Vec<MidiNoteEvent> {
    let mut notes: Vec<MidiNoteEvent> = Vec::new();
    // Key: (channel << 7) | note_number, Value: (cumulative_tick_start, velocity)
    let mut active: std::collections::HashMap<u16, (u64, u8)> = std::collections::HashMap::new();
    let mut cumulative_ticks: u64 = 0;

    for event in events {
        cumulative_ticks += event.tick_offset;
        let channel = event.status & 0x0F;
        let msg_type = event.status & 0xF0;

        match msg_type {
            0x90 => {
                // Note On
                let note = event.data1;
                let velocity = event.data2;
                let key = ((channel as u16) << 7) | (note as u16);

                if velocity == 0 {
                    // Note On with velocity 0 = Note Off
                    if let Some((start_tick, start_vel)) = active.remove(&key) {
                        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                        notes.push(MidiNoteEvent {
                            start_sec,
                            end_sec,
                            note: note as f32,
                            velocity: start_vel,
                            channel,
                            muted: false,
                            release_velocity: 0,
                        });
                    }
                } else {
                    // Note On: close an already active note of the same key first
                    if let Some((start_tick, start_vel)) = active.remove(&key) {
                        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                        notes.push(MidiNoteEvent {
                            start_sec,
                            end_sec,
                            note: note as f32,
                            velocity: start_vel,
                            channel,
                            muted: false,
                            release_velocity: 0,
                        });
                    }
                    active.insert(key, (cumulative_ticks, velocity));
                }
            }
            0x80 => {
                // Note Off
                let note = event.data1;
                let key = ((channel as u16) << 7) | (note as u16);
                if let Some((start_tick, start_vel)) = active.remove(&key) {
                    let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                    let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                    notes.push(MidiNoteEvent {
                        start_sec,
                        end_sec,
                        note: note as f32,
                        velocity: start_vel,
                        channel,
                        muted: false,
                        release_velocity: 0,
                    });
                }
            }
            _ => {
                // CC, pitch bend, program change etc. are not handled here
            }
        }
    }

    // Close notes that are still active
    let remaining: Vec<(u16, u64, u8)> = active
        .into_iter()
        .map(|(k, (tick, vel))| (k, tick, vel))
        .collect();
    for (key, start_tick, velocity) in remaining {
        let note = (key & 0x7F) as u8;
        let channel = (key >> 7) as u8;
        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
        notes.push(MidiNoteEvent {
            start_sec,
            end_sec,
            note: note as f32,
            velocity,
            channel,
            muted: false,
            release_velocity: 0,
        });
    }

    notes.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    notes
}

/// Converts CC / pitch bend / program change / aftertouch events of a REAPER MIDI source into
/// expression events. Timing uses the same delta-tick accumulation as notes; the result stays in
/// source-domain absolute seconds (the caller applies SOFFS / reverse / first-note alignment).
fn reaper_midi_events_to_expression(
    events: &[ReaperMidiEvent],
    ticks_per_qn: u32,
    bpm: f64,
) -> Vec<MidiExpressionEvent> {
    let mut out = Vec::new();
    let mut cumulative_ticks: u64 = 0;
    for event in events {
        cumulative_ticks += event.tick_offset;
        let channel = event.status & 0x0F;
        let kind = match event.status & 0xF0 {
            0xB0 => Some(MidiExpressionKind::ControlChange {
                channel,
                controller: event.data1,
                value: event.data2,
            }),
            0xE0 => Some(MidiExpressionKind::PitchBend {
                channel,
                value: (((event.data2 as i16) << 7) | event.data1 as i16) - 8192,
            }),
            0xC0 => Some(MidiExpressionKind::ProgramChange {
                channel,
                program: event.data1,
            }),
            0xD0 => Some(MidiExpressionKind::ChannelAftertouch {
                channel,
                value: event.data1,
            }),
            0xA0 => Some(MidiExpressionKind::PolyAftertouch {
                channel,
                key: event.data1,
                value: event.data2,
            }),
            _ => None,
        };
        if let Some(kind) = kind {
            out.push(MidiExpressionEvent {
                time_sec: midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm),
                kind,
            });
        }
    }
    out
}

fn process_midi_item(
    item: &ReaperItem,
    take: &ReaperTake,
    track_id: &str,
    time_offset: f64,
    midi_source: &ReaperMidiSourceData,
    project_bpm: f64,
    clips: &mut Vec<Clip>,
    reaper_group_map: &mut HashMap<i32, Vec<String>>,
) {
    let bpm = resolve_midi_bpm(midi_source, project_bpm);

    let mut notes = reaper_midi_events_to_notes(&midi_source.events, midi_source.ticks_per_qn, bpm);
    let mut expression =
        reaper_midi_events_to_expression(&midi_source.events, midi_source.ticks_per_qn, bpm);

    if notes.is_empty() {
        return;
    }

    // Apply SOFFS and PLAYRATE
    let soffs = take.s_offs.max(0.0);
    let raw_play_rate = take.play_rate.first().copied().unwrap_or(1.0);
    let reversed_playback = raw_play_rate < 0.0;
    let play_rate = raw_play_rate.abs().max(0.01);

    for note in &mut notes {
        note.start_sec -= soffs;
        note.end_sec -= soffs;
    }
    for event in &mut expression {
        event.time_sec -= soffs;
    }

    let item_length = clamp_import_length(item.length);

    // Filter out notes entirely outside the window (source time window)
    notes.retain(|n| n.end_sec > 0.0 && n.start_sec < item_length * play_rate);

    // Reverse (PLAYRATE < 0): the source window content is mirrored, consistent with the audio
    // path; never drop the PLAYRATE sign silently.
    if reversed_playback {
        let span = item_length * play_rate;
        for note in &mut notes {
            let s = note.start_sec.clamp(0.0, span);
            let e = note.end_sec.clamp(0.0, span);
            note.start_sec = span - e;
            note.end_sec = span - s;
        }
        notes.retain(|n| n.end_sec > n.start_sec + 1e-6);
        notes.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for event in &mut expression {
            event.time_sec = (span - event.time_sec).clamp(0.0, span);
        }
        expression.retain(|event| event.time_sec >= 0.0 && event.time_sec <= span);
    }

    if notes.is_empty() {
        return;
    }

    // Normalise so the earliest note starts at clip-relative 0
    let first_start = notes
        .iter()
        .map(|n| n.start_sec)
        .fold(f64::INFINITY, f64::min);
    for note in &mut notes {
        note.start_sec -= first_start;
        note.end_sec -= first_start;
    }
    expression.retain(|event| event.time_sec >= first_start - 1e-9);
    for event in &mut expression {
        event.time_sec = (event.time_sec - first_start).max(0.0);
    }
    expression.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));

    let min_note = notes.iter().fold(127.0f32, |m, n| m.min(n.note));
    let max_note = notes.iter().fold(0.0f32, |m, n| m.max(n.note));

    let item_muted = item.mute.first().copied().unwrap_or(0) != 0;
    // MIDI take volume envelopes are not consumed in v1 (see the MIDI branch of process_item), but
    // the knob is neutralised the same way when a VOLENV is active.
    let take_gain = take_linear_gain(item, take, take_volume_envelope_active(take));
    let clip_start = clamp_import_position(item.position) + time_offset;

    let clip_id = new_clip_id();
    let clip_name = if take.name.is_empty() {
        let short_id = clip_id.strip_prefix("clip_").unwrap_or(&clip_id);
        format!("MIDI {}", short_id)
    } else {
        take.name.clone()
    };

    clips.push({
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.id = clip_id.clone();
        clip.group_id = None;
        clip.track_id = track_id.to_string();
        clip.name = clip_name;
        clip.start_sec = clip_start;
        clip.length_sec = item_length.max(0.1);
        clip.color = "cyan".to_string();
        clip.set_source_path(None);
        clip.set_source_path_relative(None);
        clip.set_duration_sec(None);
        clip.set_duration_frames(None);
        clip.set_source_sample_rate(None);
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(Some(PitchRange {
            min: min_note,
            max: max_note,
        }));
        clip.set_gain(convert_volume(take_gain));
        clip.clip_gain = convert_volume(item_trim_gain(item));
        clip.muted = item_muted;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(item_length * play_rate);
        clip.set_playback_rate(play_rate as f32);
        clip.clip_playback_rate = 1.0;
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        // A MIDI item has no source media to loop; Loop stays off.
        clip.set_loop_enabled(false);
        // REAPER SNAPOFFS: offset from the item start, clamped to the Clip length.
        clip.snap_offset_sec = item.snap_offs.max(0.0).min(item_length.max(0.0));
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_shape = 0.0;
        clip.fade_out_shape = 0.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.fade_in_curve = String::new();
        clip.fade_out_curve = String::new();
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_projected_midi_take(Some({
            let mut data = midi_take::MidiTakeData::from_legacy_notes(
                notes.clone(),
                false,
                "MIDI".to_string(),
            );
            data.expression = expression;
            data.ticks_per_beat = midi_source.ticks_per_qn.min(u16::MAX as u32) as u16;
            data.source_bpm = bpm;
            data.length_sec = item_length * play_rate;
            data.refresh_hash();
            data
        }));
        clip.set_midi_note_data(Some(notes));
        clip.set_midi_fill_gaps(false);
        clip
    });

    if let Some(gid) = item.group_id {
        reaper_group_map.entry(gid).or_default().push(clip_id);
    }
}

#[cfg(test)]
mod tests;
