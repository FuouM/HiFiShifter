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

use crate::interchange::common::{
    clip_color, is_audio_supported, new_clip_id, new_track_id, segment_overlap_sec, track_color,
};

/// Converts REAPER's linear volume multiplier to a HiFiShifter gain. Item trim x take volume
/// reaches +24 dB (16x), matching the `crate::gain` range. A negative take volume
/// (phase inversion in REAPER) takes the absolute value to keep loudness.
fn convert_volume(vol: f64) -> f32 {
    gain::clamp_gain(vol.abs() as f32)
}

// Since v4 the Clip stores REAPER's fade shape/curvature values directly (no named-curve enum).
use super::parser::reaper_fade_shape_dir;

mod envelopes;
mod items;
mod midi;

use envelopes::*;
use items::*;
use midi::*;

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
            let color_idx = ordered_track_ids.len() + new_tracks.len();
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
                color: track_color(color_idx),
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
        bar_offset_sec: 0.0,
        pickup_beats: 0.0,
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
            color: track_color(hs_tracks.len()),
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
        bar_offset_sec: 0.0,
        pickup_beats: 0.0,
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

#[cfg(test)]
mod tests;
