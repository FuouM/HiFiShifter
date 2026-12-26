//! VocalShifter clipboard import (.clb.vshp / .clb.vsp): selected items only, aligned to the
//! playhead, mapped onto existing tracks like the REAPER clipboard.

use super::*;
use crate::error_code::ErrorCode;

/// Imports the selected Items from a VocalShifter clipboard project file (.clb.vshp / .clb.vsp):
/// only Items marked `selected`; the earliest start of all Items aligns to `playhead_sec`; the
/// track mapping follows the Reaper clipboard logic (from `selected_track_idx`).
pub fn import_vsp_clipboard(
    data: &[u8],
    vsp_file_dir: &Path,
    playhead_sec: f64,
    selected_track_idx: usize,
    ordered_track_ids: &[String],
    next_track_order: i32,
) -> Result<VspImportResult, String> {
    let (project, vsp_tracks, item_bases, item_exts) = parse_vsp_file(data)?;

    let sample_rate = project.sample_rate.max(1) as f64;

    // Filter the selected Item indices
    let selected_indices: Vec<usize> = item_bases
        .iter()
        .enumerate()
        .filter(|(_, base)| base.selected)
        .map(|(i, _)| i)
        .collect();

    // Without selected Items, fall back to importing the selected tracks
    if selected_indices.is_empty() {
        return import_vsp_clipboard_selected_tracks(
            &project,
            &vsp_tracks,
            &item_bases,
            &item_exts,
            vsp_file_dir,
            ordered_track_ids,
            next_track_order,
        );
    }

    // Smallest start time of the selected Items, used to align to the playhead
    let min_start_sec = selected_indices
        .iter()
        .map(|&i| item_bases[i].start_sample / sample_rate)
        .fold(f64::MAX, f64::min);
    let time_offset = if min_start_sec.is_finite() {
        playhead_sec - min_start_sec
    } else {
        0.0
    };

    // Collect the original track indices used by the selected Items (deduplicated, sorted)
    let mut unique_track_indices: Vec<i32> = selected_indices
        .iter()
        .map(|&i| item_bases[i].track_index)
        .collect();
    unique_track_indices.sort();
    unique_track_indices.dedup();

    // Original track index to target track offset (increasing from 0)
    let track_idx_to_offset: std::collections::HashMap<i32, usize> = unique_track_indices
        .iter()
        .enumerate()
        .map(|(offset, &idx)| (idx, offset))
        .collect();

    let mut skipped_files: Vec<String> = Vec::new();
    let mut hs_clips: Vec<Clip> = Vec::new();
    let mut new_tracks: Vec<Track> = Vec::new();
    let mut created_track_ids: std::collections::HashMap<usize, String> =
        std::collections::HashMap::new();
    let mut pitch_data_by_track: std::collections::HashMap<String, Vec<PitchFrameAccumulator>> =
        std::collections::HashMap::new();
    let mut extra_curve_data_by_track: std::collections::HashMap<
        String,
        Vec<ExtraCurveAccumulator>,
    > = std::collections::HashMap::new();
    let mut synth_mode_by_track: std::collections::HashMap<String, i32> =
        std::collections::HashMap::new();

    let mut next_order = next_track_order.max(ordered_track_ids.len() as i32);

    for &item_idx in &selected_indices {
        let base = &item_bases[item_idx];
        let ext = item_exts.get(item_idx);

        // Determine the target track
        let track_offset = track_idx_to_offset
            .get(&base.track_index)
            .copied()
            .unwrap_or(0);
        let target_track_idx = selected_track_idx + track_offset;
        let target_track_id = if target_track_idx < ordered_track_ids.len() {
            ordered_track_ids[target_track_idx].clone()
        } else if let Some(id) = created_track_ids.get(&target_track_idx) {
            id.clone()
        } else {
            // A new track must be created
            let tid = new_track_id();
            let is_world = ext.map(|e| is_world_algo(e.algo_type)).unwrap_or(false);
            let algo = if is_world {
                PitchAnalysisAlgo::WorldDll
            } else {
                PitchAnalysisAlgo::VocalShifterVslib
            };
            let vsp_track = vsp_tracks.get(base.track_index as usize);
            let track_name = vsp_track
                .map(|t| t.name.clone())
                .unwrap_or_else(|| format!("Track {}", next_order + 1));
            let color_idx = ordered_track_ids.len() + new_tracks.len();
            new_tracks.push(Track {
                id: tid.clone(),
                name: track_name,
                parent_id: None,
                order: next_order,
                muted: false,
                solo: false,
                volume: 1.0,
                compose_enabled: false,
                pitch_analysis_algo: algo,
                color: track_color(color_idx),
            });
            created_track_ids.insert(target_track_idx, tid.clone());
            next_order += 1;
            tid
        };

        // Record the synth_mode of the track (World is no longer ignored)
        if let Some(e) = ext {
            synth_mode_by_track
                .entry(target_track_id.clone())
                .or_insert_with(|| algo_synth_mode(e.algo_type));
        }

        // Resolve the audio path
        let audio_path = resolve_vsp_path(&base.audio_path, vsp_file_dir);

        // ─── MIDI file to pitch reference block ───
        if is_midi_file(&audio_path) {
            if !Path::new(&audio_path).exists() {
                skipped_files.push(base.audio_path.clone());
                continue;
            }

            let item_start_sec = base.start_sample / sample_rate + time_offset;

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

            let bpm_val = if project.bpm > 0.0 {
                project.bpm
            } else {
                120.0
            };
            match create_midi_clip_from_file(
                &audio_path,
                &target_track_id,
                item_start_sec,
                rate,
                bpm_val,
            ) {
                Ok(clip) => {
                    hs_clips.push(clip);
                }
                Err(_e) => {
                    skipped_files.push(base.audio_path.clone());
                }
            }
            continue;
        }

        if !is_audio_supported(&audio_path) {
            skipped_files.push(base.audio_path.clone());
            continue;
        }
        if !Path::new(&audio_path).exists() {
            skipped_files.push(base.audio_path.clone());
            continue;
        }

        let item_start_sec = base.start_sample / sample_rate + time_offset;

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
                    clip.track_id = target_track_id.clone();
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

                write_pitch_data_for_segment(
                    &target_track_id,
                    pitch_points,
                    seg_src_start,
                    seg_src_end,
                    clip_start,
                    rate64,
                    0.0,
                    0.0,
                    &mut pitch_data_by_track,
                );

                // Always write the extra curve data (including World)
                write_extra_curves_for_segment(
                    &target_track_id,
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
                clip.track_id = target_track_id.clone();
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

            write_pitch_data_for_segment(
                &target_track_id,
                pitch_points,
                0.0,
                source_duration_sec,
                item_start_sec,
                rate as f64,
                0.0,
                0.0,
                &mut pitch_data_by_track,
            );

            // Always write the extra curve data (including World)
            write_extra_curves_for_segment(
                &target_track_id,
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

    // Build the pitch parameters
    let project_end = hs_clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(32.0_f64, f64::max);
    let frame_period_ms = CTRP_FRAME_PERIOD * 1000.0;

    let mut params_by_root_track: BTreeMap<String, TrackParamsState> = BTreeMap::new();

    for track_id in created_track_ids.values().chain(ordered_track_ids.iter()) {
        if let Some(points) = pitch_data_by_track.get(track_id) {
            if points.is_empty() {
                continue;
            }
            let total_frames = ((project_end * 1000.0 / frame_period_ms).ceil() as usize).max(1);
            let mut pitch_edit = vec![0.0f32; total_frames];

            for (frame_idx, acc) in points.iter().enumerate() {
                if frame_idx >= total_frames {
                    break;
                }
                if acc.weight > 0.0 {
                    pitch_edit[frame_idx] = (acc.sum / acc.weight) as f32;
                }
            }

            // Build the vslib extra curves and parameters
            let extra_curves = extra_curve_data_by_track
                .get(track_id)
                .map(|ecm| build_extra_curves_from_accumulators(ecm, total_frames))
                .unwrap_or_default();

            let mut extra_params: std::collections::HashMap<String, f64> =
                std::collections::HashMap::new();
            if let Some(&sm) = synth_mode_by_track.get(track_id) {
                extra_params.insert("synth_mode".to_string(), sm as f64);
            }

            params_by_root_track.insert(
                track_id.clone(),
                build_imported_track_params(
                    frame_period_ms,
                    pitch_edit,
                    extra_curves,
                    extra_params,
                ),
            );
        }
    }

    // Enable synthesis on new tracks with pitch data
    for track in &mut new_tracks {
        if params_by_root_track.contains_key(&track.id) {
            track.compose_enabled = true;
        }
    }

    let mut timeline = TimelineState {
        tracks: new_tracks,
        clips: hs_clips,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: project.bpm.max(1.0),
        bar_offset_sec: 0.0,
        pickup_beats: 0.0,
        playhead_sec: 0.0,
        project_sec: project_end,
        params_by_root_track,
        project_scale_notes: vec![0, 2, 4, 5, 7, 9, 11],
        tempo_map: None,
        disabled_group_ids: HashSet::new(),
        next_track_order: next_order,
    };
    timeline.normalize_clip_takes();
    log_imported_pitch_params(&timeline);

    Ok(VspImportResult {
        timeline,
        skipped_files,
        beats_per_bar: project.time_sig_num.clamp(1, 32) as u32,
    })
}

/// Imports the tracks marked selected when the clipboard project file has no selected Item. The
/// target tracks are always new and start positions stay as they are (no cursor alignment).
pub(super) fn import_vsp_clipboard_selected_tracks(
    project: &VspProject,
    vsp_tracks: &[VspTrack],
    item_bases: &[VspItemBase],
    item_exts: &[VspItemExt],
    vsp_file_dir: &Path,
    ordered_track_ids: &[String],
    next_track_order: i32,
) -> Result<VspImportResult, String> {
    let sample_rate = project.sample_rate.max(1) as f64;

    // Find the selected track indices
    let selected_track_indices: Vec<usize> = vsp_tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.selected)
        .map(|(i, _)| i)
        .collect();

    if selected_track_indices.is_empty() {
        return Err(ErrorCode::NoSelectedItems.code().into());
    }

    let selected_set: std::collections::HashSet<usize> =
        selected_track_indices.iter().copied().collect();

    let mut skipped_files: Vec<String> = Vec::new();
    let mut hs_tracks: Vec<Track> = Vec::new();
    let mut hs_clips: Vec<Clip> = Vec::new();
    let mut pitch_data_by_track: std::collections::HashMap<String, Vec<PitchFrameAccumulator>> =
        std::collections::HashMap::new();
    let mut extra_curve_data_by_track: std::collections::HashMap<
        String,
        Vec<ExtraCurveAccumulator>,
    > = std::collections::HashMap::new();
    let mut synth_mode_by_track: std::collections::HashMap<String, i32> =
        std::collections::HashMap::new();

    // Start order of auto-created tracks: order may be sparse; the caller passes
    // max(next_track_order, existing max order + 1) so new tracks come last.
    let mut track_order = next_track_order.max(ordered_track_ids.len() as i32);

    // Original track index + (is_world, synth_mode) to the new HiFiShifter track ID
    let mut vsp_to_hs_track: std::collections::HashMap<(i32, bool, i32), String> =
        std::collections::HashMap::new();

    // First appearance of each algorithm in the selected tracks (to order split tracks)
    let mut earliest_start_by_algo: std::collections::HashMap<(i32, bool, i32), f64> =
        std::collections::HashMap::new();
    for (i, base) in item_bases.iter().enumerate() {
        if !selected_set.contains(&(base.track_index as usize)) {
            continue;
        }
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

    // Create new tracks for each selected track (split by algorithm pair)
    for &vsp_idx in &selected_track_indices {
        let vsp_track = &vsp_tracks[vsp_idx];

        // Collect all distinct (is_world, synth_mode) pairs in this track
        let mut algo_pairs: std::collections::HashSet<(bool, i32)> =
            std::collections::HashSet::new();
        for (i, base) in item_bases.iter().enumerate() {
            if base.track_index as usize == vsp_idx {
                let pair = item_exts
                    .get(i)
                    .map(|e| algo_type_to_hs(e.algo_type))
                    .unwrap_or((false, 1));
                algo_pairs.insert(pair);
            }
        }

        let has_mixed = algo_pairs.len() > 1;

        if has_mixed {
            let mut sorted: Vec<(bool, i32)> = algo_pairs.into_iter().collect();
            // Order the split tracks by first appearance time
            sorted.sort_by(|a, b| {
                let ka = (vsp_idx as i32, a.0, a.1);
                let kb = (vsp_idx as i32, b.0, b.1);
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
                let algo = if is_world {
                    PitchAnalysisAlgo::WorldDll
                } else {
                    PitchAnalysisAlgo::VocalShifterVslib
                };
                let id = new_track_id();
                let color_idx = ordered_track_ids.len() + hs_tracks.len();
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
                    color: track_color(color_idx),
                });
                vsp_to_hs_track.insert((vsp_idx as i32, is_world, synth_mode), id);
                track_order += 1;
            }
        } else {
            let (is_world, _synth_mode) = algo_pairs.into_iter().next().unwrap_or((false, 1));
            let algo = if is_world {
                PitchAnalysisAlgo::WorldDll
            } else {
                PitchAnalysisAlgo::VocalShifterVslib
            };
            let id = new_track_id();
            let color_idx = ordered_track_ids.len() + hs_tracks.len();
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
                color: track_color(color_idx),
            });
            vsp_to_hs_track.insert((vsp_idx as i32, is_world, _synth_mode), id);
            track_order += 1;
        }
    }

    // Import all Items on the selected tracks (original start positions kept)
    for (i, base) in item_bases.iter().enumerate() {
        if !selected_set.contains(&(base.track_index as usize)) {
            continue;
        }

        let ext = item_exts.get(i);

        let (is_world, synth_mode) = ext
            .map(|e| algo_type_to_hs(e.algo_type))
            .unwrap_or((false, 1));
        let Some(track_id) = vsp_to_hs_track
            .get(&(base.track_index, is_world, synth_mode))
            .or_else(|| {
                // Fallback: any mapping under the same original track index
                vsp_to_hs_track
                    .iter()
                    .find(|(&(i, _, _), _)| i == base.track_index)
                    .map(|(_, id)| id)
            })
            .cloned()
        else {
            continue;
        };

        // Record the synth_mode of the track (World is no longer ignored)
        if let Some(e) = ext {
            let sm = algo_synth_mode(e.algo_type);
            synth_mode_by_track.entry(track_id.clone()).or_insert(sm);
        }

        let audio_path = resolve_vsp_path(&base.audio_path, vsp_file_dir);

        // ─── MIDI file to pitch reference block ───
        if is_midi_file(&audio_path) {
            if !Path::new(&audio_path).exists() {
                skipped_files.push(base.audio_path.clone());
                continue;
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

            let bpm_val = if project.bpm > 0.0 {
                project.bpm
            } else {
                120.0
            };
            match create_midi_clip_from_file(&audio_path, &track_id, item_start_sec, rate, bpm_val)
            {
                Ok(clip) => {
                    hs_clips.push(clip);
                }
                Err(_e) => {
                    skipped_files.push(base.audio_path.clone());
                }
            }
            continue;
        }

        if !is_audio_supported(&audio_path) {
            skipped_files.push(base.audio_path.clone());
            continue;
        }
        if !Path::new(&audio_path).exists() {
            skipped_files.push(base.audio_path.clone());
            continue;
        }

        let item_start_sec = base.start_sample / sample_rate;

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
        let time_markers = ext.map(|e| &e.time_markers[..]).unwrap_or(&[]);
        let pitch_points = ext.map(|e| &e.pitch_points[..]).unwrap_or(&[]);

        if time_markers.len() >= 3 {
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
                let rate64 = (rate as f64).max(0.0001);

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
                // Always write the extra curve data (including World)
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
            // Always write the extra curve data (including World)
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

    // Build the pitch parameters
    let project_end = hs_clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(32.0_f64, f64::max);
    let frame_period_ms = CTRP_FRAME_PERIOD * 1000.0;

    let mut params_by_root_track: BTreeMap<String, TrackParamsState> = BTreeMap::new();

    for track in &hs_tracks {
        if let Some(points) = pitch_data_by_track.get(&track.id) {
            if points.is_empty() {
                continue;
            }
            let total_frames = ((project_end * 1000.0 / frame_period_ms).ceil() as usize).max(1);
            let mut pitch_edit = vec![0.0f32; total_frames];

            for (frame_idx, acc) in points.iter().enumerate() {
                if frame_idx < total_frames {
                    pitch_edit[frame_idx] = (acc.sum / acc.weight) as f32;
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

    // Enable synthesis on tracks with pitch data
    for track in &mut hs_tracks {
        if params_by_root_track.contains_key(&track.id) {
            track.compose_enabled = true;
        }
    }

    let mut timeline = TimelineState {
        tracks: hs_tracks,
        clips: hs_clips,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: project.bpm.max(1.0),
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
