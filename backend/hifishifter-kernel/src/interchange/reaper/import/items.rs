//! Item processing: one REAPER item (audio or MIDI takes, fades, stretch markers, take
//! envelopes) becomes one or more HiFiShifter clips.

use super::*;

/// Computes the item fades, split into "manual fade length" (index 1) and "auto crossfade
/// length" (index 2).
///
/// Returns `(manual_fade_in_sec, manual_fade_out_sec, auto_fade_in_sec, auto_fade_out_sec)`.
/// Fades come only from the FADEIN/FADEOUT lines (the take volume envelope is not used to
/// derive fades); see the design notes.
pub(super) fn effective_item_fades(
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
pub(super) fn take_geometry(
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

pub(super) fn reaper_take_volume(values: &[f64], explicit_take: bool) -> f64 {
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
pub(super) fn item_trim_gain(item: &ReaperItem) -> f64 {
    item.default_take
        .vol_pan
        .first()
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
}

pub(super) fn take_linear_gain(
    item: &ReaperItem,
    take: &ReaperTake,
    take_volume_overridden: bool,
) -> f64 {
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
pub(super) fn take_volume_envelope_active(take: &ReaperTake) -> bool {
    find_active_envelope(&take.envelopes, VOL_ENV_TYPES).is_some()
}

/// Index of the active take of a REAPER Item in `[default_take] + takes`; follows the
/// selection rule of `ReaperItem::active_take()`.
pub(super) fn reaper_active_take_index(item: &ReaperItem) -> usize {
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
pub(super) fn build_audio_clip_take(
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
    let audio_path = crate::interchange::paths::resolve_import_path(&raw_path, base_dir);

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

// ─── item processing ───

#[derive(Default, Clone, Copy)]
pub(super) struct PitchFrameAccumulator {
    pub(super) sum: f64,
    pub(super) weight: f64,
}

/// Processes one Reaper Item into one or more HiFiShifter Clips.
///
/// `time_offset`: time offset aligning clipboard data to the cursor; 0 for .rpp import.
///
/// `pitch_accum` / `curves_accum`: pitch offsets and VOL/PAN/MUTE envelope promotion data of the
/// active take (accumulated per target track, turned into frame curves at build time).
pub(super) fn process_item(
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
    let audio_path = crate::interchange::paths::resolve_import_path(&raw_path, base_dir);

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

/// Builds the pitch_edit frame array from the accumulator; values are semitone offsets added to
/// pitch_orig after pitch analysis.
pub(super) fn build_pitch_frames(accum: &[PitchFrameAccumulator], total_frames: usize) -> Vec<f32> {
    let mut frames = vec![0.0f32; total_frames];
    for (idx, acc) in accum.iter().enumerate() {
        if idx < total_frames && acc.weight > 0.0 {
            frames[idx] = (acc.sum / acc.weight) as f32;
        }
    }
    frames
}

// ─── helpers ───

pub(super) fn clip_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Audio")
        .to_string()
}
