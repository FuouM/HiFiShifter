//! Convert selected HiFiShifter clips into REAPERMedia clipboard data.

use crate::reaper_parser::{
    item_time_to_take_env_u, ReaperData, ReaperEnvelope, ReaperIgnTempo, ReaperItem,
    ReaperMidiEvent, ReaperMidiSourceData, ReaperSource, ReaperTrack,
};
use crate::state::{Clip, ClipTake, TimelineState};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct ReaperExportResult {
    pub bytes: Vec<u8>,
    pub exported_clip_count: usize,
    pub skipped_clip_count: usize,
    pub track_count: usize,
}

/// Writes the FADEIN/FADEOUT array: `[shape, manual length, auto crossfade length, rounded
/// shape (mirror slot), auto selector, curve dir, 0]` (layout from REAPER 7.x samples, see
/// `reaper_parser::reaper_fade_shape_dir`). Index 6 (second curve parameter) is undocumented
/// and always 0. Manual/auto come from `fade_*_sec` and `auto_fade_*_sec` of the clip.
pub(crate) fn fade_values(
    shape: f64,
    dir: f64,
    manual_length_sec: f64,
    auto_length_sec: f64,
) -> Vec<f64> {
    let shape = if shape.is_finite() { shape } else { 0.0 };
    let mirror_base = shape.trunc().clamp(0.0, 255.0);
    vec![
        shape,
        manual_length_sec.max(0.0),
        auto_length_sec.max(0.0),
        mirror_base,
        if auto_length_sec > 1e-9 { 1.0 } else { 0.0 },
        dir.clamp(-1.0, 1.0),
        0.0,
    ]
}

fn source_bounds(take: &ClipTake, clip_length_sec: f64) -> (f64, f64) {
    // Forward: keep a negative source_start (negative SOFFS = leading silence). Reverse goes
    // through the SECTION domain (STARTPOS cannot be negative), clamped to >= 0.
    let start = if take.reversed {
        take.source_start_sec.max(0.0)
    } else {
        take.source_start_sec
    };
    let mut end = take.source_end_sec.max(start);
    if end <= start {
        end = take
            .duration_sec
            .filter(|duration| *duration > start)
            .unwrap_or_else(|| start + clip_length_sec * take.playback_rate.max(0.01) as f64);
    }
    (start, end.max(start))
}

/// Map a media source path to the SOURCE type REAPER accepts.
///
/// REAPER only recognises WAVE, MP3 and FLAC as named audio source types.
/// Video containers and every other format (WMA, OGG, M4A, etc.) must be
/// written as VIDEO, otherwise REAPER fails to parse the clipboard data.
fn reaper_source_type(path: &str) -> &'static str {
    let path = std::path::Path::new(path);

    if hifishifter_kernel::media::is_video_extension(path) {
        return "VIDEO";
    }

    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => "WAVE",
        Some(ext) if ext.eq_ignore_ascii_case("mp3") => "MP3",
        Some(ext) if ext.eq_ignore_ascii_case("flac") => "FLAC",
        _ => "VIDEO",
    }
}

/// Builds the `<SOURCE>` block of a take. `section` = `Some((mode, start, length))` writes a
/// `SECTION` wrapper, `None` a bare source; `MODE` bits: `hifishifter_kernel::take_geometry`.
fn audio_source(take: &ClipTake, section: Option<(i32, f64, f64)>) -> ReaperSource {
    let path = take.source_path.clone().unwrap_or_default();
    let mut source = ReaperSource::new();
    match section {
        Some((mode, start_sec, length_sec)) => {
            source.source_type = "SECTION".to_string();
            source.file_path = path;
            source.section_mode = mode;
            source.section_start_sec = Some(start_sec);
            source.section_length_sec = Some(length_sec.max(0.0));
        }
        None => {
            source.source_type = reaper_source_type(&path).to_string();
            source.file_path = path;
        }
    }
    source
}

fn midi_source(take: &ClipTake, bpm: f64) -> ReaperSource {
    let data = take.midi_take.as_ref();
    let ppq = data
        .map(|data| data.ticks_per_beat.max(1) as u32)
        .unwrap_or(960)
        .clamp(24, 32767);
    let owned_notes;
    let notes: &[hifishifter_kernel::midi_import::MidiNoteEvent] = if let Some(data) = data {
        owned_notes = if data.has_pitch_source() {
            data.baked_notes()
        } else {
            data.notes.clone()
        };
        owned_notes.as_slice()
    } else {
        take.midi_note_data.as_deref().unwrap_or(&[])
    };
    let mut events: Vec<ReaperMidiEvent> = Vec::new();
    let mut raw_events: Vec<(u64, u8, u8, u8)> = Vec::new();

    for note in notes {
        let note_number = note.note.clamp(0.0, 127.0).round() as u8;
        let velocity = note.velocity;
        let channel = note.channel.min(15);
        let start_tick =
            (note.start_sec.max(0.0) * ppq as f64 * bpm.max(1.0) / 60.0).round() as u64;
        let end_tick = ((note.end_sec.max(note.start_sec) * ppq as f64 * bpm.max(1.0) / 60.0)
            .round() as u64)
            .max(start_tick);
        raw_events.push((start_tick, 0x90 | channel, note_number, velocity));
        raw_events.push((end_tick, 0x80 | channel, note_number, 0));
    }

    // Expression events (CC / pitch bend / program change / aftertouch) must be written too, or
    // they vanish after an RPP round trip.
    if let Some(data) = data {
        let tick_at =
            |sec: f64| -> u64 { (sec.max(0.0) * ppq as f64 * bpm.max(1.0) / 60.0).round() as u64 };
        for event in &data.expression {
            let tick = tick_at(event.time_sec);
            let (status, data1, data2) = match &event.kind {
                hifishifter_kernel::midi_take::MidiExpressionKind::ControlChange {
                    channel,
                    controller,
                    value,
                } => (0xB0 | channel.min(&15), *controller & 0x7F, *value & 0x7F),
                hifishifter_kernel::midi_take::MidiExpressionKind::PitchBend { channel, value } => {
                    let raw = (*value as i32 + 8192).clamp(0, 16383) as u16;
                    (
                        0xE0 | channel.min(&15),
                        (raw & 0x7F) as u8,
                        ((raw >> 7) & 0x7F) as u8,
                    )
                }
                hifishifter_kernel::midi_take::MidiExpressionKind::ProgramChange {
                    channel,
                    program,
                } => (0xC0 | channel.min(&15), *program & 0x7F, 0),
                hifishifter_kernel::midi_take::MidiExpressionKind::ChannelAftertouch {
                    channel,
                    value,
                } => (0xD0 | channel.min(&15), *value & 0x7F, 0),
                hifishifter_kernel::midi_take::MidiExpressionKind::PolyAftertouch {
                    channel,
                    key,
                    value,
                } => (0xA0 | channel.min(&15), *key & 0x7F, *value & 0x7F),
                // A 3-byte RPP E line cannot express SysEx/Meta; they stay in the Take but are
                // not written into this event stream.
                _ => continue,
            };
            raw_events.push((tick, status, data1, data2));
        }
    }

    raw_events.sort_by_key(|event| (event.0, event.1));
    let mut cumulative_tick = 0_u64;
    for (tick, status, data1, data2) in raw_events {
        events.push(ReaperMidiEvent {
            tick_offset: tick.saturating_sub(cumulative_tick),
            status,
            data1,
            data2,
        });
        cumulative_tick = tick;
    }

    let mut source = ReaperSource::new();
    source.source_type = "MIDI".to_string();
    source.midi_source = Some(ReaperMidiSourceData {
        ticks_per_qn: ppq,
        events,
        igntempo: Some(ReaperIgnTempo {
            ignore_project: false,
            tempo: bpm.max(1.0),
            beats: 4,
            beat_note: 4,
        }),
    });
    source
}

fn fill_reaper_take(
    dest: &mut crate::reaper_parser::ReaperTake,
    take: &ClipTake,
    clip_length_sec: f64,
    bpm: f64,
    is_item_default: bool,
    output_playback_rate: f32,
    // Item-level gain (`Clip::clip_gain`) goes into `VOLPAN[0]`; REAPER item gain and take gain
    // are separate fields and must not be merged into `VOLPAN[2]`.
    item_gain: f32,
) -> bool {
    let rate = output_playback_rate.clamp(0.01, 100.0) as f64;
    dest.name = take.name.clone();
    // REAPER fields: the item default take is `VOLPAN <item trim> <pan> <take volume> <pan law>`;
    // an explicit take is `TAKEVOLPAN <pan> <take volume> <pan law>` (default `0 1 -1`), not the
    // four-value form.
    dest.vol_pan = if is_item_default {
        vec![item_gain as f64, 0.0, take.gain as f64, -1.0]
    } else {
        vec![0.0, take.gain as f64, -1.0]
    };
    dest.play_rate = vec![rate, 1.0, 0.0, -1.0, 0.0, 0.0025];
    // Channel mode write-back (0..=4 map to REAPER CHANMODE). Multi-channel encodings >= 5 were
    // downgraded to the five modes on import and cannot be restored; expected.
    dest.chan_mode =
        hifishifter_kernel::channel_mode::TakeChannelMode::to_reaper_chanmode(take.channel_mode);

    let has_midi = take
        .midi_take
        .as_ref()
        .is_some_and(|data| !data.notes.is_empty())
        || take
            .midi_note_data
            .as_ref()
            .is_some_and(|notes| !notes.is_empty());
    if has_midi {
        dest.s_offs = 0.0;
        dest.source = Some(midi_source(take, bpm));
        return true;
    }

    let source_path = take.source_path.as_deref().unwrap_or("").trim();
    if source_path.is_empty() {
        return false;
    }

    // Total media length: only source of the reverse mirror axis (duration, else frames / rate).
    let media_dur = take
        .duration_sec
        .filter(|d| d.is_finite() && *d > 1e-9)
        .or_else(|| {
            take.duration_frames
                .zip(take.source_sample_rate)
                .filter(|(frames, sr)| *sr > 0 && *frames > 0)
                .map(|(frames, sr)| frames as f64 / sr as f64)
        });

    if take.reversed && take.loop_enabled {
        if let Some(d) = media_dur {
            // Reverse + Loop: the host's `MODE 3` makes the source the whole media (wrap domain is
            // naturally right); the phase is carried by the mirrored `SOFFS`.
            let anchor = take.source_end_sec.min(d).rem_euclid(d);
            dest.s_offs = (d - anchor).rem_euclid(d);
            dest.source = Some(audio_source(
                take,
                Some((
                    hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
                        | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                    0.0,
                    anchor,
                )),
            ));
            return true;
        }
        // Media length unknown: degrade to the generic reverse path below (best effort).
    }

    let (start, end) = source_bounds(take, clip_length_sec);
    let source_span = (end - start).max(0.0);

    if take.reversed {
        // Reverse (non-Loop): the host's own encoding, `MODE 3` (whole media + reverse) with
        // mirrored `SOFFS = D - forward window end` (REAPER 7.85 `Toggle take reverse`). Without
        // the media length fall back to `MODE 2` (reverse inside the section, `SOFFS 0`).
        let (mode, section_start, s_offs) = match media_dur.filter(|d| end <= *d + 1e-9) {
            Some(axis) => (
                hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
                    | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                0.0,
                (axis - end).max(0.0),
            ),
            None => (
                hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                start,
                0.0,
            ),
        };
        dest.s_offs = s_offs;
        dest.source = Some(audio_source(take, Some((mode, section_start, source_span))));
    } else {
        // Forward: plain SOURCE + SOFFS carries the entry anchor (negative = leading silence).
        // Loop wraps over the whole media file (native semantics), no SECTION needed.
        dest.s_offs = start;
        dest.source = Some(audio_source(take, None));
    }
    true
}

fn build_item(
    clip: &Clip,
    bpm: f64,
    curves: &ClipExportCurves,
    qn_at: &dyn Fn(f64) -> f64,
) -> Option<ReaperItem> {
    let mut working = clip.clone();
    working.normalize_takes();
    if working.takes.is_empty() {
        return None;
    }
    let active_idx = working.active_take_index().min(working.takes.len() - 1);

    let mut item = ReaperItem::default();
    item.position = working.start_sec.max(0.0);
    item.length = working.length_sec.max(0.001);
    // Dual time base (native form): POSITION/LENGTH carry QN values (tempo map integral).
    item.position_qn = Some(qn_at(item.position));
    item.length_qn = Some(qn_at(item.position + item.length) - item.position_qn.unwrap_or(0.0));
    // SnapOffset: offset from the clip start, passed straight through like REAPER SNAPOFFS.
    item.snap_offs = working.snap_offset_sec.max(0.0);
    // LOOP is an item-level REAPER flag: when takes differ only the active take's value survives
    // a round trip (a limit of the RPP format, not an omission).
    item.is_loop = working.takes[active_idx].loop_enabled;
    item.all_takes = false;
    // Manual and auto crossfade lengths go into separate slots (index 1 / index 2 + selector);
    // shape and curvature are exported unchanged.
    item.fade_in = fade_values(
        working.fade_in_shape,
        working.fade_in_dir,
        working.fade_in_sec,
        working.auto_fade_in_sec,
    );
    item.fade_out = fade_values(
        working.fade_out_shape,
        working.fade_out_dir,
        working.fade_out_sec,
        working.auto_fade_out_sec,
    );
    item.mute = vec![if working.muted { 1 } else { 0 }, 0];
    item.selected = false;

    let active_take = working.takes[active_idx].clone();
    // RPP has no item-level PLAYRATE line: a take's PLAYRATE is its effective rate. The default
    // take (= active take) writes the combined rate `clip_rate x take_rate`, otherwise items
    // with a rate lose it on a round trip; explicit takes write their own combined rate.
    let clip_rate = if working.clip_playback_rate.is_finite() && working.clip_playback_rate > 1e-6 {
        working.clip_playback_rate
    } else {
        1.0
    };
    let combined_rate_f32 = clip_rate * active_take.playback_rate;
    let combined_rate = combined_rate_f32 as f64;
    if !fill_reaper_take(
        &mut item.default_take,
        &active_take,
        working.length_sec,
        bpm,
        true,
        combined_rate_f32,
        working.clip_gain,
    ) {
        return None;
    }

    // ── pitch parameter line to the active take's PITCHENV (ITEM-level block of the default
    // take) ── coordinate u = (t - item_pos) x |PLAYRATE[0]| (single conversion point
    // `item_time_to_take_env_u`); values are not clamped. MIDI takes write no pitch envelope.
    if active_take.midi_note_data.is_none() && active_take.midi_take.is_none() {
        if let Some(env) = build_take_pitch_envelope(curves, item.length, combined_rate) {
            item.default_take.envelopes.push(env);
        }
    }

    // Explicit TAKE blocks list every take except the active one (carried by default_take); do
    // not `skip(1)`. None gets a SEL mark: without SEL the importer falls back to default_take,
    // restoring the active choice.
    for (idx, take) in working.takes.iter().enumerate() {
        if idx == active_idx {
            continue;
        }
        let mut dest = crate::reaper_parser::ReaperTake::default();
        if fill_reaper_take(
            &mut dest,
            take,
            working.length_sec,
            bpm,
            false,
            clip_rate * take.playback_rate,
            working.clip_gain,
        ) {
            dest.selected = false;
            item.takes.push(dest);
        }
    }

    Some(item)
}

// ─── parameter lines to REAPER envelopes ─────────────────────────────────────

// Simplification tolerance and breakpoint algorithm live only in
// `hifishifter_kernel::pitch_bridge` (shared with the plugin bridge).
use hifishifter_kernel::pitch_bridge::{
    simplify_breakpoints, SIMPLIFY_TOLERANCE_PAN, SIMPLIFY_TOLERANCE_PITCH,
    SIMPLIFY_TOLERANCE_VOLUME,
};

/// Parameter line view of each exported clip (pre-resolved by the command layer).
///
/// All slices align at "frame 0 = clip start"; the frame period is `frame_period_ms`.
#[derive(Debug, Clone, Default)]
pub struct ClipExportCurves {
    pub frame_period_ms: f64,
    /// Per-frame semitone offset; 0 = no pitch correction (silent / unanalysed / unedited frame).
    pub pitch_offset: Option<Vec<f32>>,
    /// Volume multiplier slice (relative to the track fader, default 1.0).
    pub volume: Option<Vec<f32>>,
    /// Pan slice (default 0.0, -1..1).
    pub pan: Option<Vec<f32>>,
}

impl ClipExportCurves {
    /// Whether any envelope data is carried.
    pub fn is_empty(&self) -> bool {
        self.pitch_offset.is_none() && self.volume.is_none() && self.pan.is_none()
    }
}

fn curve_default_value(key: &str) -> f32 {
    if key == "pan" {
        0.0
    } else {
        1.0
    }
}

/// Curve slice (frame 0 = clip start), padded with the parameter default. `start_frame` must
/// come from `frame_grid::clip_frame_window` (frame k represents k x fp); an own `floor` would
/// shift the whole curve one frame early.
fn slice_curve_with_default(
    curve: &[f32],
    start_frame: usize,
    count: usize,
    default: f32,
) -> Vec<f32> {
    (0..count)
        .map(|i| curve.get(start_frame + i).copied().unwrap_or(default))
        .collect()
}

/// Pre-resolves the parameter line view of an export clip (render-identical merge:
/// `clip.extra_curves[key]` overrides the root track curve per key).
pub fn build_clip_export_curves(timeline: &TimelineState, clip: &Clip) -> ClipExportCurves {
    let root = timeline.resolve_root_track_id(&clip.track_id);
    let root_entry = root
        .as_deref()
        .and_then(|id| timeline.params_by_root_track.get(id));
    // Compose gate, same as rendering: a root track without Compose does not render pitch curves,
    // so nothing is exported (stale data otherwise). Child tracks follow the root track's Compose
    // via the parent chain; a missing root counts as off.
    let root_compose_enabled = root
        .as_deref()
        .and_then(|id| timeline.tracks.iter().find(|t| t.id == id))
        .map(|t| t.compose_enabled)
        .unwrap_or(false);
    let frame_period_ms = root_entry
        .map(|entry| entry.frame_period_ms.max(0.1))
        .unwrap_or(5.0);
    // Same conversion as pitch (`frame_grid`): volume/pan slices must land on the frames the
    // assembly side writes, or the envelopes are one frame apart.
    let (start_frame, end_frame) = hifishifter_kernel::frame_grid::clip_frame_window(
        clip.start_sec,
        clip.length_sec,
        frame_period_ms,
    );
    let frame_count = end_frame - start_frame;

    let merged_curve = |key: &str| -> Option<Vec<f32>> {
        // Render-identical merge: clip.extra_curves[key] overrides root[key] (whole key);
        // volume accepts the legacy `hifigan_volume` key (as common_volume_curve_for_clip).
        let legacy_key = if key == "volume" {
            Some("hifigan_volume")
        } else {
            None
        };
        let clip_override = clip
            .extra_curves
            .as_ref()
            .and_then(|c| c.get(key).or_else(|| legacy_key.and_then(|k| c.get(k))));
        let root_curve = root_entry.and_then(|e| {
            e.extra_curves
                .get(key)
                .or_else(|| legacy_key.and_then(|k| e.extra_curves.get(k)))
        });
        let curve = clip_override.or(root_curve)?;
        Some(slice_curve_with_default(
            curve,
            start_frame,
            frame_count,
            curve_default_value(key),
        ))
    };

    ClipExportCurves {
        frame_period_ms,
        volume: merged_curve("volume"),
        pan: merged_curve("pan"),
        // Unrecognised-frame filling lives only at this seam (clipboard and `.rpp` export both
        // go through here), so `build_take_pitch_envelope` only writes.
        pitch_offset: if root_compose_enabled {
            hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
                timeline,
                clip,
                &hifishifter_kernel::pitch_editing::take_pitch_fill_policy(frame_period_ms),
            )
        } else {
            None
        },
    }
}

/// Line-of-sight simplification: extend while all samples between polyline segments deviate by
/// at most the tolerance, otherwise land on a breakpoint. All-default gives an empty table;
/// both endpoints (range_start, range_end) are always written (do not rely on hold semantics
/// across Item / segment boundaries); flat non-default gives exactly 2 points.
///
/// Pitch parameter line to the active take's PITCHENV (ITEM-level block of the default take):
/// u = t_rel x combined rate (`item_time_to_take_env_u`), endpoints forced (u=0 and
/// u=item_length x rate), 0 = no pitch correction written as an explicit point, values not
/// clamped, DEFSHAPE range from the maximum offset. No filling is done here: unrecognised
/// frames are filled upstream in `build_clip_export_curves`.
fn build_take_pitch_envelope(
    curves: &ClipExportCurves,
    item_length_sec: f64,
    combined_rate: f64,
) -> Option<ReaperEnvelope> {
    let values = curves.pitch_offset.as_ref()?;
    let frame_period_ms = if curves.frame_period_ms > 0.0 {
        curves.frame_period_ms
    } else {
        5.0
    };
    let samples: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i as f64 * frame_period_ms / 1000.0, *v as f64))
        .collect();
    let range_end = item_length_sec.max(1e-6);
    let breakpoints = simplify_breakpoints(&samples, 0.0, range_end, 0.0, SIMPLIFY_TOLERANCE_PITCH);
    if breakpoints.is_empty() {
        return None;
    }

    let points: Vec<Vec<f64>> = breakpoints
        .iter()
        .map(|(t, v)| {
            vec![
                item_time_to_take_env_u(*t, combined_rate),
                *v,
                0.0, // shape = linear
            ]
        })
        .collect();
    let max_abs = points.iter().map(|p| p[1].abs()).fold(0.0_f64, f64::max);
    let display_range = (max_abs.ceil() as i64).clamp(3, 96) as f64;

    Some(ReaperEnvelope {
        env_type: "PITCHENV".to_string(),
        act: vec![1, -1],
        seg_range: None,
        points,
        def_shape: Some(vec![0.0, display_range, -1.0]),
    })
}

/// Volume/pan parameter lines to ENVSEG track envelope segments (one per continuous clip
/// group). VOLENV2 = track fader x curve (absolute); PANENV2 is sign-flipped before writing
/// (REAPER and HS pan signs are opposite); the segment range is the group span (gap <= 1
/// frame is continuous, clips without curve data break groups and fall outside every segment);
/// coordinates are segment-relative with forced endpoints, the QN domain converted via bpm.
fn build_track_envseg_envelopes(
    clip_pairs: &[(&Clip, &ClipExportCurves)],
    track_volume: f64,
    timeline: &TimelineState,
) -> Vec<ReaperEnvelope> {
    // QN fields come from the tempo map integral (native semantics; not seconds x constant BPM).
    let converter = crate::commands::TempoTickConverter::new(timeline, timeline.bpm);
    let qn_at = move |sec: f64| -> f64 { converter.sec_to_qn(sec) };
    let mut out = Vec::new();
    build_envseg_for_key(
        clip_pairs,
        EnvSegKey::Volume,
        "VOLENV2",
        track_volume,
        SIMPLIFY_TOLERANCE_VOLUME,
        track_volume,
        &qn_at,
        &mut out,
    );
    build_envseg_for_key(
        clip_pairs,
        EnvSegKey::Pan,
        "PANENV2",
        0.0,
        SIMPLIFY_TOLERANCE_PAN,
        1.0,
        &qn_at,
        &mut out,
    );
    out
}

/// Parameter line kinds of an ENVSEG segment.
#[derive(Clone, Copy, PartialEq)]
enum EnvSegKey {
    Volume,
    Pan,
}

fn build_envseg_for_key(
    clip_pairs: &[(&Clip, &ClipExportCurves)],
    key: EnvSegKey,
    env_type: &str,
    default_value: f64,
    tolerance: f64,
    volume_factor: f64,
    qn_at: &dyn Fn(f64) -> f64,
    out: &mut Vec<ReaperEnvelope>,
) {
    // Frame period derived from the actual samples (default 5 ms; root curves may differ); a
    // hard-coded 5 ms would split groups that are continuous.
    let base_frame_period_ms = clip_pairs
        .iter()
        .map(|(_, curves)| curves.frame_period_ms)
        .fold(5.0f64, f64::max);
    let merge_gap_sec = base_frame_period_ms / 1000.0 + 1e-6;

    // Samples per clip (absolute project seconds); clips without curve data produce none.
    let mut entries: Vec<(f64, f64, Option<Vec<(f64, f64)>>)> = clip_pairs
        .iter()
        .map(|(clip, curves)| {
            let clip_start = clip.start_sec.max(0.0);
            let clip_end = clip_start + clip.length_sec.max(0.0);
            let curve = match key {
                EnvSegKey::Volume => curves.volume.as_ref(),
                EnvSegKey::Pan => curves.pan.as_ref(),
            };
            let fp = if curves.frame_period_ms > 0.0 {
                curves.frame_period_ms
            } else {
                base_frame_period_ms
            };
            let samples = curve.map(|curve| {
                curve
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let t = clip_start + i as f64 * fp / 1000.0;
                        let value = match key {
                            // VOLENV2 = absolute value (fader x curve multiplier).
                            EnvSegKey::Volume => (volume_factor * *v as f64)
                                .clamp(0.0, f64::from(hifishifter_kernel::gain::GAIN_MAX)),
                            EnvSegKey::Pan => crate::reaper_pan::hifi_pan_to_reaper(*v as f64),
                        };
                        (t, value)
                    })
                    .filter(|(t, _)| *t <= clip_end + merge_gap_sec)
                    .collect::<Vec<(f64, f64)>>()
            });
            (clip_start, clip_end, samples)
        })
        .collect();
    entries.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Continuous group aggregation.
    let mut group: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut group_start = 0.0f64;
    let mut group_end = 0.0f64;
    let flush = |group: &mut Vec<Vec<(f64, f64)>>,
                 group_start: &mut f64,
                 group_end: &mut f64,
                 out: &mut Vec<ReaperEnvelope>| {
        if group.is_empty() {
            return;
        }
        let (start, end) = (*group_start, *group_end);
        let mut samples: Vec<(f64, f64)> = group.drain(..).flatten().collect();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        let relative: Vec<(f64, f64)> = samples.into_iter().map(|(t, v)| (t - start, v)).collect();
        let span_end = end - start;
        let breakpoints = simplify_breakpoints(&relative, 0.0, span_end, default_value, tolerance);
        if !breakpoints.is_empty() {
            // Native REAPER clipboard semantics: SEG_RANGE = [start s, end s, start QN, end QN]
            // (the second field is the end, not a length; both absolute like item POSITION); PT
            // position and the 8th field QN are project-absolute, and REAPER aligns the first
            // copied time to the cursor on paste, which keeps segment/item relations.
            let start_qn = qn_at(start);
            let end_qn = qn_at(start + span_end);
            let points = breakpoints
                .iter()
                .map(|(t, v)| vec![start + t, *v, 0.0, 0.0, 0.0, 0.0, 0.0, qn_at(start + t)])
                .collect();
            out.push(ReaperEnvelope {
                env_type: env_type.to_string(),
                act: vec![1, -1],
                seg_range: Some(vec![start, start + span_end, start_qn, end_qn]),
                points,
                def_shape: None,
            });
        }
        *group_start = 0.0;
        *group_end = 0.0;
    };

    for (clip_start, clip_end, samples) in entries {
        match samples {
            Some(samples) if !samples.is_empty() => {
                let contiguous = !group.is_empty() && clip_start <= group_end + merge_gap_sec;
                if !contiguous {
                    flush(&mut group, &mut group_start, &mut group_end, out);
                }
                if group.is_empty() {
                    group_start = clip_start;
                    group_end = clip_end;
                } else {
                    group_end = group_end.max(clip_end);
                }
                group.push(samples);
            }
            _ => {
                // A clip without curve data breaks the group (its range joins no segment).
                flush(&mut group, &mut group_start, &mut group_end, out);
            }
        }
    }
    flush(&mut group, &mut group_start, &mut group_end, out);
}

pub fn build_reaper_clipboard(
    timeline: &TimelineState,
    clip_ids: &[String],
    curves_by_clip: &BTreeMap<String, ClipExportCurves>,
) -> Result<ReaperExportResult, String> {
    let unique_ids: Vec<&String> = {
        let mut seen = std::collections::HashSet::new();
        clip_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .collect()
    };

    let mut items_by_track: BTreeMap<usize, Vec<ReaperItem>> = BTreeMap::new();
    // (exported track index -> that track's (clip, curve view) pairs, for envelope segments)
    let mut clips_by_track: BTreeMap<usize, Vec<(&Clip, &ClipExportCurves)>> = BTreeMap::new();
    let mut skipped_clip_count = 0_usize;
    // Shared empty view for clips without curve data (lives for the whole export).
    let empty_curves = ClipExportCurves::default();
    // Dual time base QN conversion (native clipboard POSITION/LENGTH/ENVSEG carry tempo-map QN).
    let qn_converter = crate::commands::TempoTickConverter::new(timeline, timeline.bpm);
    let qn_at = move |sec: f64| -> f64 { qn_converter.sec_to_qn(sec) };
    let qn_at = &qn_at;

    for clip_id in unique_ids {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == *clip_id) else {
            skipped_clip_count += 1;
            continue;
        };
        let Some(track_index) = timeline
            .tracks
            .iter()
            .position(|track| track.id == clip.track_id)
        else {
            skipped_clip_count += 1;
            continue;
        };
        let curves = curves_by_clip.get(clip_id).unwrap_or(&empty_curves);
        let Some(item) = build_item(clip, timeline.bpm, curves, qn_at) else {
            skipped_clip_count += 1;
            continue;
        };
        items_by_track.entry(track_index).or_default().push(item);
        clips_by_track
            .entry(track_index)
            .or_default()
            .push((clip, curves));
    }

    if items_by_track.is_empty() {
        return Err("reaper_export_no_supported_clips".to_string());
    }

    let track_indices: Vec<usize> = items_by_track.keys().copied().collect();
    let first_track_index = track_indices.first().copied().unwrap_or(0);

    let mut data = ReaperData::default();
    data.is_track_data = false;
    for (offset, track_index) in track_indices.iter().enumerate() {
        let mut track = ReaperTrack::default();
        track.items = items_by_track.remove(track_index).unwrap_or_default();
        track.items.sort_by(|left, right| {
            left.position
                .partial_cmp(&right.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // ── volume/pan parameter lines to ENVSEG track envelope segments ──
        if let Some(clip_pairs) = clips_by_track.remove(track_index) {
            // VOLENV2 is absolute: use the chained effective fader gain (root x parent x child,
            // as compute_track_gains); a clip's own track volume would lose the root gain.
            let track_volume = timeline
                .tracks
                .get(*track_index)
                .map(|t| timeline.effective_track_volume(&t.id) as f64)
                .unwrap_or(1.0);
            track.envelopes = build_track_envseg_envelopes(&clip_pairs, track_volume, timeline);
        }
        data.tracks.push(track);
        data.track_offsets
            .push(track_index.saturating_sub(first_track_index));
        if offset == 0 {
            data.track_offsets[0] = 0;
        }
    }

    let exported_clip_count = data.tracks.iter().map(|track| track.items.len()).sum();
    let bytes = crate::reaper_parser::serialize_reaper_clipboard(&data, false);
    Ok(ReaperExportResult {
        bytes,
        exported_clip_count,
        skipped_clip_count,
        track_count: data.tracks.len(),
    })
}

/// Round-trip helper used by tests.
#[cfg(test)]
pub(crate) fn parse_for_test(bytes: &[u8]) -> crate::reaper_parser::ReaperData {
    crate::reaper_parser::parse_clipboard_bytes(bytes).expect("parse exported REAPER clipboard")
}

#[cfg(test)]
#[path = "reaper_export/tests.rs"]
mod tests;
