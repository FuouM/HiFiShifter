// VocalShifter project file (.vshp / .vsp) parsing and conversion. Binary, little endian,
// made of data blocks (PRJP, TRKP, ITMP, Itmp, Ctrp, Time).
// Design notes: docs/backend/hifishifter-kernel/interchange/vocalshifter.md

use crate::midi_import::{self, MidiNoteEvent};
use crate::models::PitchRange;
use crate::state::{Clip, PitchAnalysisAlgo, TimelineState, Track, TrackParamsState};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

mod clipboard;
mod format;

pub use clipboard::import_vsp_clipboard;
use format::*;

/// VocalShifter pitch value 0 = C-1 (MIDI 0), 6000 = C4 (MIDI 60); midi_note = vsp_pitch / 100.0
const VSP_PITCH_TO_MIDI: f64 = 1.0 / 100.0;

/// Fixed interval of each Ctrp tuning point (seconds)
const CTRP_FRAME_PERIOD: f64 = 0.005;

use crate::interchange::common::{
    clip_color, is_audio_supported, new_clip_id, new_track_id, segment_overlap_sec, track_color,
};

/// Standard MIDI file extensions
const SUPPORTED_MIDI_EXTS: &[&str] = &["mid", "midi", "smf"];

// ─── import result ───

pub struct VspImportResult {
    pub timeline: TimelineState,
    pub skipped_files: Vec<String>,
    pub beats_per_bar: u32,
}

#[derive(Default, Clone, Copy)]
struct PitchFrameAccumulator {
    sum: f64,
    weight: f64,
    disabled_weight: f64,
}

/// Accumulator collecting vslib extra curve frame data (weighted average).
#[derive(Default, Clone, Copy)]
struct ExtraCurveAccumulator {
    formant_shift_sum: f64,
    vol_sum: f64,
    dyn_orig_sum: f64,
    dyn_edit_sum: f64,
    pan_sum: f64,
    breathiness_sum: f64,
    weight: f64,
    /// Weight used separately to average formant, counting only non-disabled points
    formant_weight: f64,
}

// ─── algorithm mapping ───

/// Maps the VocalShifter algo_type to (is_world, synth_mode).
///
/// - M=0 => vslib SYNTHMODE_M (monophonic)
/// - V=1 => vslib SYNTHMODE_MF (monophonic + formant correction)
/// - P=2 => vslib SYNTHMODE_P (polyphonic)
/// - R=4 => vslib SYNTHMODE_M (percussion has no counterpart yet, falls back to monophonic)
/// - World=8 → WorldDll
/// - others => V algorithm => vslib SYNTHMODE_MF
fn algo_type_to_hs(algo_type: i16) -> (bool, i32) {
    match algo_type {
        0 => (false, 0), // M → SYNTHMODE_M
        1 => (false, 1), // V → SYNTHMODE_MF
        2 => (false, 2), // P → SYNTHMODE_P
        4 => (false, 0), // R -> SYNTHMODE_M (no counterpart yet)
        8 => (true, 0),  // World
        _ => (false, 1), // default V -> SYNTHMODE_MF
    }
}

/// Whether the algo_type is the World algorithm.
fn is_world_algo(algo_type: i16) -> bool {
    algo_type_to_hs(algo_type).0
}

/// The vslib synth_mode of an algo_type.
fn algo_synth_mode(algo_type: i16) -> i32 {
    algo_type_to_hs(algo_type).1
}

// ─── conversion into a HiFiShifter project ───

/// Reads audio info on import. Video sources only get a header probe (no full audio track decode
/// at import); waveform peaks are generated asynchronously by the frontend later.
fn read_audio_info_for_import(
    path: &str,
    preview_points: usize,
) -> Option<crate::audio_utils::WavInfo> {
    if crate::media::is_video_extension(Path::new(path)) {
        crate::audio_utils::try_read_audio_header_only(Path::new(path))
    } else {
        crate::audio_utils::try_read_wav_info(Path::new(path), preview_points)
    }
}

fn is_midi_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            SUPPORTED_MIDI_EXTS
                .iter()
                .any(|&ext| ext.eq_ignore_ascii_case(e))
        })
        .unwrap_or(false)
}

/// Creates a pitch reference block (Pitch Reference Clip) from a MIDI file: parses the standard
/// MIDI file, merges the notes of all tracks into one Clip and normalises note times after
/// applying the play rate so the earliest note starts at clip-relative 0.
fn create_midi_clip_from_file(
    midi_path: &str,
    track_id: &str,
    start_sec: f64,
    playback_rate: f64,
    bpm: f64,
) -> Result<Clip, String> {
    let midi_result = midi_import::parse_midi_file(Path::new(midi_path), Some(bpm))?;

    // Merge the notes of all tracks
    let mut notes: Vec<MidiNoteEvent> = midi_result.track_notes.into_iter().flatten().collect();
    notes.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if notes.is_empty() {
        return Err("MIDI file contains no notes".into());
    }

    let rate = playback_rate.max(0.01);

    // Normalise so the earliest note starts at 0 (in source time, not divided by the play rate to
    // avoid applying it twice downstream)
    let first_start = notes
        .iter()
        .map(|n| n.start_sec)
        .fold(f64::INFINITY, f64::min);
    for note in &mut notes {
        note.start_sec -= first_start;
        note.end_sec -= first_start;
    }

    let last_end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);

    let min_note = notes.iter().fold(127.0f32, |m, n| m.min(n.note));
    let max_note = notes.iter().fold(0.0f32, |m, n| m.max(n.note));

    let clip_name = Path::new(midi_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("MIDI")
        .to_string();

    Ok({
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.id = new_clip_id();
        clip.group_id = None;
        clip.track_id = track_id.to_string();
        clip.name = clip_name;
        clip.start_sec = start_sec;
        clip.length_sec = (last_end / rate).max(0.1);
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
        clip.set_gain(1.0);
        clip.clip_gain = 1.0;
        clip.muted = false;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(last_end);
        clip.set_playback_rate(rate as f32);
        clip.clip_playback_rate = 1.0;
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        // A MIDI clip (pitch reference block) has no source media to loop; Loop stays off.
        clip.set_loop_enabled(false);
        clip.snap_offset_sec = 0.0;
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_curve = String::new();
        clip.fade_out_curve = String::new();
        clip.fade_in_shape = 0.0;
        clip.fade_out_shape = 0.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_midi_note_data(Some(notes));
        clip.set_midi_fill_gaps(false);
        clip
    })
}

/// Converts the VocalShifter volume multiplier (1.0 = 0 dB) into the HiFiShifter 0.0-1.0 volume
/// range (HiFiShifter defaults to 0.9; VocalShifter 1.0 is full volume).
fn convert_volume(vs_volume: f64) -> f32 {
    (vs_volume as f32).clamp(0.0, 1.0)
}

/// Converts parsed VocalShifter data into a HiFiShifter TimelineState.
pub fn import_vsp(data: &[u8], vsp_file_dir: &Path) -> Result<VspImportResult, String> {
    let (project, vsp_tracks, item_bases, item_exts) = parse_vsp_file(data)?;

    let sample_rate = project.sample_rate.max(1) as f64;
    let bpm = if project.bpm > 0.0 {
        project.bpm
    } else {
        120.0
    };

    let mut skipped_files: Vec<String> = Vec::new();

    // ─── step 1: create the track mapping ───
    // Detect original tracks that mix algorithms and need splitting
    // key: (original_track_index, is_world, synth_mode) → new_track_id
    let mut track_algo_map: std::collections::HashMap<(i32, bool, i32), String> =
        std::collections::HashMap::new();
    let mut hs_tracks: Vec<Track> = Vec::new();
    let mut track_order: i32 = 0;

    // Count the algorithms used in each original track (by (is_world, synth_mode) pair)
    let mut track_algos: std::collections::HashMap<i32, std::collections::HashSet<(bool, i32)>> =
        std::collections::HashMap::new();
    for (i, base) in item_bases.iter().enumerate() {
        let pair = item_exts
            .get(i)
            .map(|e| algo_type_to_hs(e.algo_type))
            .unwrap_or((false, 1));
        track_algos
            .entry(base.track_index)
            .or_default()
            .insert(pair);
    }

    // Earliest appearance of each (original track index, algo_pair), used to order split tracks
    let mut earliest_start_by_algo: std::collections::HashMap<(i32, bool, i32), f64> =
        std::collections::HashMap::new();
    for (i, base) in item_bases.iter().enumerate() {
        let pair = item_exts
            .get(i)
            .map(|e| algo_type_to_hs(e.algo_type))
            .unwrap_or((false, 1));
        let start_sec = base.start_sample / sample_rate;
        let key = (base.track_index, pair.0, pair.1);
        let entry = earliest_start_by_algo.entry(key).or_insert(f64::INFINITY);
        if start_sec.is_finite() && start_sec < *entry {
            *entry = start_sec;
        }
    }

    // Create a HiFiShifter track for each VspTrack
    for (vsp_idx, vsp_track) in vsp_tracks.iter().enumerate() {
        let idx = vsp_idx as i32;
        let algos = track_algos.get(&idx);
        let has_mixed = algos.map(|s| s.len() > 1).unwrap_or(false);

        if has_mixed {
            // Needs splitting: one track per distinct (is_world, synth_mode), ordered by the first
            // appearance of an audio block of that algorithm in the original track
            let mut sorted: Vec<(bool, i32)> = algos
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            sorted.sort_by(|a, b| {
                let ka = (idx, a.0, a.1);
                let kb = (idx, b.0, b.1);
                let ta = earliest_start_by_algo
                    .get(&ka)
                    .copied()
                    .unwrap_or(f64::INFINITY);
                let tb = earliest_start_by_algo
                    .get(&kb)
                    .copied()
                    .unwrap_or(f64::INFINITY);
                ta.partial_cmp(&tb).unwrap_or(std::cmp::Ordering::Equal)
            });
            for (is_world, synth_mode) in sorted {
                let id = new_track_id();
                let algo = if is_world {
                    PitchAnalysisAlgo::WorldDll
                } else {
                    PitchAnalysisAlgo::VocalShifterVslib
                };
                hs_tracks.push(Track {
                    id: id.clone(),
                    name: vsp_track.name.clone(),
                    parent_id: None,
                    order: track_order,
                    muted: vsp_track.muted,
                    solo: vsp_track.solo,
                    volume: convert_volume(vsp_track.volume),
                    compose_enabled: false,
                    pitch_analysis_algo: algo,
                    color: track_color(hs_tracks.len()),
                });
                track_algo_map.insert((idx, is_world, synth_mode), id);
                track_order += 1;
            }
        } else {
            // Single algorithm or no audio items
            let (is_world, synth_mode) = algos
                .and_then(|s| s.iter().next().copied())
                .unwrap_or((false, 1));
            let algo = if is_world {
                PitchAnalysisAlgo::WorldDll
            } else {
                PitchAnalysisAlgo::VocalShifterVslib
            };
            let id = new_track_id();
            hs_tracks.push(Track {
                id: id.clone(),
                name: vsp_track.name.clone(),
                parent_id: None,
                order: track_order,
                muted: vsp_track.muted,
                solo: vsp_track.solo,
                volume: convert_volume(vsp_track.volume),
                compose_enabled: false,
                pitch_analysis_algo: algo,
                color: track_color(hs_tracks.len()),
            });
            // Single algorithm: map the exact (is_world, synth_mode) pair
            track_algo_map.insert((idx, is_world, synth_mode), id);
            track_order += 1;
        }
    }

    // Create tracks for items that reference a track index beyond vsp_tracks
    for base in &item_bases {
        if (base.track_index as usize) >= vsp_tracks.len() {
            let idx = base.track_index;
            if !track_algo_map.keys().any(|&(i, _, _)| i == idx) {
                let id = new_track_id();
                hs_tracks.push(Track {
                    id: id.clone(),
                    name: format!("Track {}", idx + 1),
                    parent_id: None,
                    order: track_order,
                    muted: false,
                    solo: false,
                    volume: 1.0,
                    compose_enabled: false,
                    pitch_analysis_algo: PitchAnalysisAlgo::default(),
                    color: track_color(hs_tracks.len()),
                });
                track_algo_map.insert((idx, false, 1), id);
                track_order += 1;
            }
        }
    }

    // ─── step 2: create clips ───
    let mut hs_clips: Vec<Clip> = Vec::new();
    // Collects pitch data per track: track_id to frame_idx to accumulated weighted value
    let mut pitch_data_by_track: std::collections::HashMap<String, Vec<PitchFrameAccumulator>> =
        std::collections::HashMap::new();
    let mut extra_curve_data_by_track: std::collections::HashMap<
        String,
        Vec<ExtraCurveAccumulator>,
    > = std::collections::HashMap::new();
    // Records the synth_mode of each track (only meaningful for vslib tracks)
    let mut synth_mode_by_track: std::collections::HashMap<String, i32> =
        std::collections::HashMap::new();

    for (i, base) in item_bases.iter().enumerate() {
        let ext = item_exts.get(i);

        // Resolve the audio path
        let audio_path = resolve_vsp_path(&base.audio_path, vsp_file_dir);

        // ─── MIDI file to pitch reference block ───
        if is_midi_file(&audio_path) {
            if !Path::new(&audio_path).exists() {
                skipped_files.push(base.audio_path.clone());
                continue;
            }

            let (is_world, synth_mode) = ext
                .map(|e| algo_type_to_hs(e.algo_type))
                .unwrap_or((false, 1));
            let track_id = track_algo_map
                .get(&(base.track_index, is_world, synth_mode))
                .or_else(|| {
                    track_algo_map
                        .iter()
                        .find(|(&(i, _, _), _)| i == base.track_index)
                        .map(|(_, id)| id)
                })
                .cloned()
                .unwrap_or_else(|| hs_tracks.first().map(|t| t.id.clone()).unwrap_or_default());

            if let Some(e) = ext {
                synth_mode_by_track
                    .entry(track_id.clone())
                    .or_insert_with(|| algo_synth_mode(e.algo_type));
            }

            let item_start_sec = base.start_sample / sample_rate;

            let time_markers = ext.map(|e| &e.time_markers[..]).unwrap_or(&[]);
            let rate = if time_markers.len() == 2 {
                let m0 = &time_markers[0];
                let m1 = &time_markers[1];
                let src_dur = ((m1.original_pos - m0.original_pos) / sample_rate).max(0.001);
                let new_dur = ((m1.new_pos - m0.new_pos) / sample_rate).max(0.001);
                (src_dur / new_dur).max(0.01)
            } else {
                1.0
            };

            match create_midi_clip_from_file(&audio_path, &track_id, item_start_sec, rate, bpm) {
                Ok(clip) => {
                    hs_clips.push(clip);
                }
                Err(_e) => {
                    skipped_files.push(base.audio_path.clone());
                }
            }
            continue;
        }

        // Check format support
        if !is_audio_supported(&audio_path) {
            skipped_files.push(base.audio_path.clone());
            continue;
        }

        // Check that the file exists
        if !Path::new(&audio_path).exists() {
            skipped_files.push(base.audio_path.clone());
            continue;
        }

        // Determine the target track
        let (is_world, synth_mode) = ext
            .map(|e| algo_type_to_hs(e.algo_type))
            .unwrap_or((false, 1));
        let track_id = track_algo_map
            .get(&(base.track_index, is_world, synth_mode))
            .or_else(|| {
                // Fallback: any mapping under the same original track index
                track_algo_map
                    .iter()
                    .find(|(&(i, _, _), _)| i == base.track_index)
                    .map(|(_, id)| id)
            })
            .cloned()
            .unwrap_or_else(|| hs_tracks.first().map(|t| t.id.clone()).unwrap_or_default());

        // Record the synth_mode of the vslib track (World is no longer ignored)
        if let Some(e) = ext {
            synth_mode_by_track
                .entry(track_id.clone())
                .or_insert_with(|| algo_synth_mode(e.algo_type));
        }

        let item_start_sec = base.start_sample / sample_rate;

        // Read the audio file info
        let audio_info = read_audio_info_for_import(&audio_path, 4096);
        let Some(info) = &audio_info else {
            // No decoder recognises the media file (for example a video without an audio track).
            skipped_files.push(base.audio_path.clone());
            continue;
        };
        let duration_sec = Some(info.duration_sec);
        let duration_frames = Some(info.total_frames);
        let source_sr = Some(info.sample_rate);
        let source_channels_hdr: Option<u16> = if info.channels > 0 {
            Some(info.channels)
        } else {
            None
        };
        let waveform_preview = Some(info.waveform_preview.clone());

        let source_duration_sec = info.duration_sec;

        // Handle time stretch markers
        let time_markers = ext.map(|e| &e.time_markers[..]).unwrap_or(&[]);
        let pitch_points = ext.map(|e| &e.pitch_points[..]).unwrap_or(&[]);

        if time_markers.len() >= 3 {
            // Non-linear stretch: split into several sub-clips
            let seg_count = time_markers.len() - 1;
            let mut segment_clip_indices: Vec<usize> = Vec::with_capacity(seg_count);
            let mut segment_actual_pre_tl: Vec<f64> = Vec::with_capacity(seg_count);
            let mut segment_actual_post_tl: Vec<f64> = Vec::with_capacity(seg_count);
            let seg_timeline_durations: Vec<f64> = (0..seg_count)
                .map(|i| {
                    let m_start = &time_markers[i];
                    let m_end = &time_markers[i + 1];
                    ((m_end.new_pos - m_start.new_pos) / sample_rate).max(0.001)
                })
                .collect();
            for seg_idx in 0..seg_count {
                let m_start = &time_markers[seg_idx];
                let m_end = &time_markers[seg_idx + 1];

                let src_start = m_start.original_pos / sample_rate;
                let src_end = m_end.original_pos / sample_rate;
                let src_dur = (src_end - src_start).max(0.001);

                let new_start = m_start.new_pos / sample_rate;
                let _new_end = m_end.new_pos / sample_rate;
                let new_dur = seg_timeline_durations[seg_idx];

                let rate = (src_dur / new_dur) as f32;

                let want_pre_tl = if seg_idx > 0 {
                    segment_overlap_sec(seg_timeline_durations[seg_idx - 1], new_dur)
                } else {
                    0.0
                };
                let want_post_tl = if seg_idx + 1 < seg_count {
                    segment_overlap_sec(new_dur, seg_timeline_durations[seg_idx + 1])
                } else {
                    0.0
                };
                let rate64 = (rate as f64).max(0.0001);
                let want_pre_src = want_pre_tl * rate64;
                let want_post_src = want_post_tl * rate64;

                let seg_src_start = (src_start - want_pre_src).max(0.0);
                let seg_src_end = (src_end + want_post_src).min(source_duration_sec.max(src_end));
                let actual_pre_tl = (src_start - seg_src_start) / rate64;
                let actual_post_tl = (seg_src_end - src_end).max(0.0) / rate64;

                let clip_start = item_start_sec + new_start - actual_pre_tl;
                let clip_length = (new_dur + actual_pre_tl + actual_post_tl).max(0.001);
                let clip_id = new_clip_id();
                let clip_name = Path::new(&audio_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Audio")
                    .to_string();
                let clip_index = hs_clips.len();

                hs_clips.push({
                    let mut clip = Clip::default();
                    clip.set_content_id(None);
                    clip.loop_period_sec = None;
                    clip.takes = vec![];
                    clip.active_take_id = None;
                    clip.id = clip_id.clone();
                    clip.group_id = None;
                    clip.track_id = track_id.clone();
                    clip.name = format!("{} ({})", clip_name, seg_idx + 1);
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
                    clip.set_waveform_preview(waveform_preview.clone());
                    clip.set_pitch_range(Some(PitchRange {
                        min: -24.0,
                        max: 24.0,
                    }));
                    clip.set_gain(1.0);
                    clip.clip_gain = 1.0;
                    clip.muted = false;
                    clip.set_source_start_sec(seg_src_start);
                    clip.set_source_end_sec(seg_src_end);
                    clip.set_playback_rate(rate.clamp(0.1, 10.0));
                    clip.clip_playback_rate = 1.0;
                    clip.set_reversed(false);
                    clip.set_channel_mode(0);
                    clip.set_source_channels(source_channels_hdr);
                    clip.set_loop_enabled(crate::config::loop_new_clips_default());
                    clip.snap_offset_sec = 0.0;
                    clip.fade_in_sec = 0.0;
                    clip.fade_out_sec = 0.0;
                    clip.fade_in_curve = String::new();
                    clip.fade_out_curve = String::new();
                    clip.fade_in_shape = 0.0;
                    clip.fade_out_shape = 0.0;
                    clip.fade_in_dir = 0.0;
                    clip.fade_out_dir = 0.0;
                    clip.fade_in_s = 0.0;
                    clip.fade_out_s = 0.0;
                    clip.auto_fade_in_sec = 0.0;
                    clip.auto_fade_out_sec = 0.0;
                    clip.extra_curves = None;
                    clip.extra_params = None;
                    clip.formant_morph = None;
                    clip.set_midi_note_data(None);
                    clip.set_midi_fill_gaps(false);
                    clip
                });
                segment_clip_indices.push(clip_index);
                segment_actual_pre_tl.push(actual_pre_tl);
                segment_actual_post_tl.push(actual_post_tl);

                // Write pitch data (Ctrp points inside the source time range)
                write_pitch_data_for_segment(
                    &track_id,
                    pitch_points,
                    seg_src_start,
                    seg_src_end,
                    clip_start,
                    rate64,
                    0.0,
                    0.0,
                    &mut pitch_data_by_track,
                );

                // Write the extra curve data (World is no longer skipped)
                write_extra_curves_for_segment(
                    &track_id,
                    pitch_points,
                    seg_src_start,
                    seg_src_end,
                    clip_start,
                    rate64,
                    0.0,
                    0.0,
                    &mut extra_curve_data_by_track,
                );
            }

            for seg_idx in 0..seg_count {
                let clip_idx = segment_clip_indices[seg_idx];
                let Some(clip) = hs_clips.get_mut(clip_idx) else {
                    continue;
                };
                let fade_in = if seg_idx > 0 {
                    (segment_actual_pre_tl[seg_idx] + segment_actual_post_tl[seg_idx - 1])
                        .min(clip.length_sec.max(0.0))
                } else {
                    0.0
                };
                let fade_out = if seg_idx + 1 < seg_count {
                    (segment_actual_post_tl[seg_idx] + segment_actual_pre_tl[seg_idx + 1])
                        .min(clip.length_sec.max(0.0))
                } else {
                    0.0
                };
                clip.fade_in_sec = fade_in;
                clip.fade_out_sec = fade_out;
            }
        } else {
            // Linear stretch or no stretch
            let (rate, clip_length) = if time_markers.len() == 2 {
                let m0 = &time_markers[0];
                let m1 = &time_markers[1];
                let src_dur = ((m1.original_pos - m0.original_pos) / sample_rate).max(0.001);
                let new_dur = ((m1.new_pos - m0.new_pos) / sample_rate).max(0.001);
                let r = src_dur / new_dur;
                (r as f32, new_dur)
            } else {
                (1.0f32, source_duration_sec)
            };

            let clip_id = new_clip_id();
            let clip_name = Path::new(&audio_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Audio")
                .to_string();

            hs_clips.push({
                let mut clip = Clip::default();
                clip.set_content_id(None);
                clip.loop_period_sec = None;
                clip.takes = vec![];
                clip.active_take_id = None;
                clip.id = clip_id.clone();
                clip.group_id = None;
                clip.track_id = track_id.clone();
                clip.name = clip_name;
                clip.start_sec = item_start_sec;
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
                clip.set_waveform_preview(waveform_preview);
                clip.set_pitch_range(Some(PitchRange {
                    min: -24.0,
                    max: 24.0,
                }));
                clip.set_gain(1.0);
                clip.clip_gain = 1.0;
                clip.muted = false;
                clip.set_source_start_sec(0.0);
                clip.set_source_end_sec(source_duration_sec);
                clip.set_playback_rate(rate.clamp(0.1, 10.0));
                clip.clip_playback_rate = 1.0;
                clip.set_reversed(false);
                clip.set_channel_mode(0);
                clip.set_source_channels(source_channels_hdr);
                clip.set_loop_enabled(crate::config::loop_new_clips_default());
                clip.snap_offset_sec = 0.0;
                clip.fade_in_sec = 0.0;
                clip.fade_out_sec = 0.0;
                clip.fade_in_curve = String::new();
                clip.fade_out_curve = String::new();
                clip.fade_in_shape = 0.0;
                clip.fade_out_shape = 0.0;
                clip.fade_in_dir = 0.0;
                clip.fade_out_dir = 0.0;
                clip.fade_in_s = 0.0;
                clip.fade_out_s = 0.0;
                clip.auto_fade_in_sec = 0.0;
                clip.auto_fade_out_sec = 0.0;
                clip.extra_curves = None;
                clip.extra_params = None;
                clip.formant_morph = None;
                clip.set_midi_note_data(None);
                clip.set_midi_fill_gaps(false);
                clip
            });

            // Write pitch data
            write_pitch_data_for_segment(
                &track_id,
                pitch_points,
                0.0,
                source_duration_sec,
                item_start_sec,
                rate as f64,
                0.0,
                0.0,
                &mut pitch_data_by_track,
            );

            // Write the extra curve data (World is no longer skipped)
            write_extra_curves_for_segment(
                &track_id,
                pitch_points,
                0.0,
                source_duration_sec,
                item_start_sec,
                rate as f64,
                0.0,
                0.0,
                &mut extra_curve_data_by_track,
            );
        }
    }

    // ─── step 3: compute the project length ───
    let project_end = hs_clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(32.0_f64, f64::max);

    // ─── step 4: build the pitch parameters ───
    let mut params_by_root_track: BTreeMap<String, TrackParamsState> = BTreeMap::new();
    let frame_period_ms = CTRP_FRAME_PERIOD * 1000.0; // 5.0ms

    for track in &hs_tracks {
        if let Some(points) = pitch_data_by_track.get(&track.id) {
            if points.is_empty() {
                continue;
            }
            let total_frames = ((project_end * 1000.0 / frame_period_ms).ceil() as usize).max(1);
            let mut pitch_edit = vec![0.0f32; total_frames];

            for (frame_idx, acc) in points.iter().enumerate() {
                if frame_idx < total_frames {
                    if acc.weight > 0.0 {
                        pitch_edit[frame_idx] = (acc.sum / acc.weight) as f32;
                    } else if acc.disabled_weight > 0.0 {
                        pitch_edit[frame_idx] = 0.0;
                    }
                }
            }

            // Build the vslib extra curves and parameters
            let extra_curves = extra_curve_data_by_track
                .get(&track.id)
                .map(|ecm| build_extra_curves_from_accumulators(ecm, total_frames))
                .unwrap_or_default();

            let mut extra_params: std::collections::HashMap<String, f64> =
                std::collections::HashMap::new();
            if let Some(&sm) = synth_mode_by_track.get(&track.id) {
                extra_params.insert("synth_mode".to_string(), sm as f64);
            }

            params_by_root_track.insert(
                track.id.clone(),
                build_imported_track_params(
                    frame_period_ms,
                    pitch_edit,
                    extra_curves,
                    extra_params,
                ),
            );
        }
    }

    // ─── step 4(b): enable synthesis on tracks with pitch data ───
    for track in &mut hs_tracks {
        if params_by_root_track.contains_key(&track.id) {
            track.compose_enabled = true;
        }
    }

    // ─── step 5: assemble the TimelineState ───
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
        tempo_map: None,
        disabled_group_ids: HashSet::new(),
        next_track_order: track_order,
    };
    timeline.normalize_clip_takes();
    log_imported_pitch_params(&timeline);

    Ok(VspImportResult {
        timeline,
        skipped_files,
        beats_per_bar: project.time_sig_num.clamp(1, 32) as u32,
    })
}

/// Writes the Ctrp tuning points into the pitch data of the given track.
fn write_pitch_data_for_segment(
    track_id: &str,
    pitch_points: &[VspPitchPoint],
    src_start_sec: f64,
    src_end_sec: f64,
    clip_start_sec: f64,
    playback_rate: f64,
    fade_in_sec: f64,
    fade_out_sec: f64,
    pitch_data: &mut std::collections::HashMap<String, Vec<PitchFrameAccumulator>>,
) {
    if pitch_points.is_empty() {
        return;
    }

    let rate = playback_rate.max(0.0001);
    let clip_end_sec = clip_start_sec + (src_end_sec - src_start_sec).max(0.0) / rate;
    if clip_end_sec <= clip_start_sec {
        return;
    }

    let start_frame = (clip_start_sec / CTRP_FRAME_PERIOD).floor().max(0.0) as usize;
    let end_frame = (clip_end_sec / CTRP_FRAME_PERIOD).ceil().max(0.0) as usize;

    let entry = pitch_data.entry(track_id.to_string()).or_default();

    // Sample per target timeline frame to avoid dropped-frame sawtooth after stretching.
    for frame_idx in start_frame..=end_frame {
        let timeline_time = frame_idx as f64 * CTRP_FRAME_PERIOD;
        if timeline_time < clip_start_sec || timeline_time > clip_end_sec {
            continue;
        }

        let rel_t = timeline_time - clip_start_sec;
        let src_time = src_start_sec + rel_t * rate;
        if src_time < src_start_sec || src_time > src_end_sec {
            continue;
        }

        let src_idx = (src_time / CTRP_FRAME_PERIOD).round().max(0.0) as usize;
        let Some(point) = pitch_points.get(src_idx) else {
            continue;
        };

        let mut weight = 1.0;
        if fade_in_sec > 0.0 {
            let fi_end = clip_start_sec + fade_in_sec;
            if timeline_time <= fi_end {
                let k = ((timeline_time - clip_start_sec) / fade_in_sec).clamp(0.0, 1.0);
                weight *= k;
            }
        }
        if fade_out_sec > 0.0 {
            let fo_start = (clip_end_sec - fade_out_sec).max(clip_start_sec);
            if timeline_time >= fo_start {
                let k = ((clip_end_sec - timeline_time) / fade_out_sec).clamp(0.0, 1.0);
                weight *= k;
            }
        }
        if weight <= 0.0 {
            continue;
        }

        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, PitchFrameAccumulator::default());
        }
        let acc = &mut entry[frame_idx];

        if point.disabled {
            acc.disabled_weight += weight;
            continue;
        }

        let midi_val = point.pitch as f64 * VSP_PITCH_TO_MIDI;
        if midi_val > 0.0 {
            acc.sum += midi_val * weight;
            acc.weight += weight;
        }
    }
}

/// Writes the extra curve data of the Ctrp points (FRM, VOL, DYN, *DYN, PAN, BRE) into the
/// accumulator; vslib algorithm tracks only.
fn write_extra_curves_for_segment(
    track_id: &str,
    pitch_points: &[VspPitchPoint],
    src_start_sec: f64,
    src_end_sec: f64,
    clip_start_sec: f64,
    playback_rate: f64,
    fade_in_sec: f64,
    fade_out_sec: f64,
    curve_data: &mut std::collections::HashMap<String, Vec<ExtraCurveAccumulator>>,
) {
    if pitch_points.is_empty() {
        return;
    }

    let rate = playback_rate.max(0.0001);
    let clip_end_sec = clip_start_sec + (src_end_sec - src_start_sec).max(0.0) / rate;
    if clip_end_sec <= clip_start_sec {
        return;
    }

    let start_frame = (clip_start_sec / CTRP_FRAME_PERIOD).floor().max(0.0) as usize;
    let end_frame = (clip_end_sec / CTRP_FRAME_PERIOD).ceil().max(0.0) as usize;

    let entry = curve_data.entry(track_id.to_string()).or_default();

    for frame_idx in start_frame..=end_frame {
        let timeline_time = frame_idx as f64 * CTRP_FRAME_PERIOD;
        if timeline_time < clip_start_sec || timeline_time > clip_end_sec {
            continue;
        }

        let rel_t = timeline_time - clip_start_sec;
        let src_time = src_start_sec + rel_t * rate;
        if src_time < src_start_sec || src_time > src_end_sec {
            continue;
        }

        let src_idx = (src_time / CTRP_FRAME_PERIOD).round().max(0.0) as usize;
        let Some(point) = pitch_points.get(src_idx) else {
            continue;
        };

        let mut weight = 1.0;
        if fade_in_sec > 0.0 {
            let fi_end = clip_start_sec + fade_in_sec;
            if timeline_time <= fi_end {
                let k = ((timeline_time - clip_start_sec) / fade_in_sec).clamp(0.0, 1.0);
                weight *= k;
            }
        }
        if fade_out_sec > 0.0 {
            let fo_start = (clip_end_sec - fade_out_sec).max(clip_start_sec);
            if timeline_time >= fo_start {
                let k = ((clip_end_sec - timeline_time) / fade_out_sec).clamp(0.0, 1.0);
                weight *= k;
            }
        }
        if weight <= 0.0 {
            continue;
        }
        // Formant offset: contributes to the formant statistics only when the point is not
        // disabled; the other parameters always contribute
        let formant_shift = point.formant as f64;

        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, ExtraCurveAccumulator::default());
        }
        let acc = &mut entry[frame_idx];

        // If the point is not disabled, count it into the formant weight sum
        if !point.disabled {
            acc.formant_shift_sum += formant_shift * weight;
            acc.formant_weight += weight;
        }
        // The other parameters (volume, dyn, pan, breathiness) contribute whether disabled or not
        acc.vol_sum += point.vol * weight;
        acc.dyn_orig_sum += point.dyn_orig * weight;
        acc.dyn_edit_sum += point.dyn_edit * weight;
        acc.pan_sum += point.pan * weight;
        acc.breathiness_sum += point.bre as f64 * weight;
        acc.weight += weight;
    }
}

/// Logs one per-track reading at the end of the import: non-zero `pitch_edit` frames,
/// user_modified, length (to diagnose "parameter line vanished after import").
fn log_imported_pitch_params(timeline: &TimelineState) {
    let tracks = timeline.tracks.len();
    let params = timeline.params_by_root_track.len();
    for (track_id, entry) in &timeline.params_by_root_track {
        let nonzero = entry
            .pitch_edit
            .iter()
            .filter(|value| value.is_finite() && **value > 0.0)
            .count();
        log::info!(
            "[import_vocalshifter] tracks={tracks} params={params} track={track_id} frames={} pitch_edit_nonzero={nonzero} user_modified={}",
            entry.pitch_edit.len(),
            entry.pitch_edit_user_modified
        );
    }
}

/// Assembles a root TrackParamsState from the imported `pitch_edit` target and the extra curves.
/// Import never forges `pitch_orig` (the analysis baseline); see the design notes.
fn build_imported_track_params(
    frame_period_ms: f64,
    pitch_edit: Vec<f32>,
    extra_curves: std::collections::HashMap<String, Vec<f32>>,
    extra_params: std::collections::HashMap<String, f64>,
) -> TrackParamsState {
    let pitch_edit_user_modified = pitch_edit
        .iter()
        .any(|value| value.is_finite() && *value > 0.0);
    TrackParamsState {
        pitch_assembly_partial: false,
        frame_period_ms,
        pitch_orig: Vec::new(),
        pitch_edit,
        pitch_edit_user_modified,
        has_pitch_adjustment_active: false,
        tension_orig: Vec::new(),
        tension_edit: Vec::new(),
        pitch_orig_key: None,
        pitch_layout_key: None,
        pending_pitch_offset: None,
        dyn_orig: Vec::new(),
        dyn_orig_key: None,
        dyn_orig_source_key: None,
        extra_curves,
        extra_params,
        extra_params_removed: Default::default(),
        pitch_projection_fingerprint: None,
        pitch_orig_pending_since_ms: None,
        param_block_edits: Default::default(),
        param_block_view: None,
    }
}

/// Builds the extra_curves HashMap from the ExtraCurveAccumulator map.
fn build_extra_curves_from_accumulators(
    acc_map: &[ExtraCurveAccumulator],
    total_frames: usize,
) -> std::collections::HashMap<String, Vec<f32>> {
    let mut formant_shift = vec![0.0f32; total_frames];
    let mut volume = vec![1.0f32; total_frames];
    let mut pan = vec![0.0f32; total_frames];
    let mut breathiness = vec![0.0f32; total_frames];

    for (frame_idx, acc) in acc_map.iter().enumerate() {
        if frame_idx < total_frames && acc.weight > 0.0 {
            let w = acc.weight;
            // For formant, average only with the weights of non-disabled points
            if acc.formant_weight > 0.0 {
                formant_shift[frame_idx] = (acc.formant_shift_sum / acc.formant_weight) as f32;
            } else {
                formant_shift[frame_idx] = 0.0;
            }

            // DYN folding: the DYN effect is folded into the `volume` curve; no `dyn_*`
            // curve is written (it would double count); see the design notes.
            let avg_vol = acc.vol_sum / w;
            let avg_dyn_orig = acc.dyn_orig_sum / w;
            let avg_dyn_edit = acc.dyn_edit_sum / w;
            let multiplier = if avg_dyn_orig.abs() < 1e-12 {
                1.0f64
            } else {
                avg_dyn_edit / avg_dyn_orig
            };
            let merged_vol = (avg_vol * multiplier) as f32;

            volume[frame_idx] = merged_vol;
            pan[frame_idx] = (acc.pan_sum / w) as f32;
            breathiness[frame_idx] = (acc.breathiness_sum / w) as f32;
        }
    }

    let mut curves = std::collections::HashMap::new();
    curves.insert("formant_shift_cents".to_string(), formant_shift);
    curves.insert("volume".to_string(), volume);
    curves.insert("pan".to_string(), pan);
    curves.insert("breathiness".to_string(), breathiness);
    curves
}

/// Resolves a path stored in a .vshp/.vsp against the project file's directory.
fn resolve_vsp_path(raw_path: &str, vsp_dir: &Path) -> String {
    crate::interchange::paths::resolve_import_path(raw_path, Some(vsp_dir))
}

#[cfg(test)]
mod tests {
    use super::build_imported_track_params;

    #[test]
    fn imported_params_leave_pitch_orig_empty_and_mark_the_target() {
        let params = build_imported_track_params(
            5.0,
            vec![60.0, 0.0, 62.0],
            Default::default(),
            Default::default(),
        );
        assert!(
            params.pitch_orig.is_empty(),
            "the analysis baseline must not be forged by import"
        );
        assert_eq!(params.pitch_edit, vec![60.0, 0.0, 62.0]);
        assert!(params.pitch_edit_user_modified);
        assert!(params.pitch_orig_key.is_none());
        assert!(params.pitch_layout_key.is_none());
    }
}
