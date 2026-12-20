use super::*;
use crate::state::TimelineState;
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::pitch_bridge::{UnvoicedFill, UnvoicedFillPolicy};

#[test]
fn multi_take_export_uses_reaper_takevolpan_layout() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Multi Take".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        // Sync after writing projection fields: takes are the export authority, or
        // normalize_takes overwrites them with stale Takes.
        let mut second = clip.active_take().clone();
        second.id = crate::state::new_id("take");
        second.name = "Second".to_string();
        second.source_path = Some("C:/audio/b.wav".to_string());
        clip.add_take(second);
        clip.set_gain(0.75);
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    // Item default take: VOLPAN <trim> <pan> <take volume> <pan law>.
    assert_eq!(item.default_take.vol_pan.len(), 4);
    assert!((item.default_take.vol_pan[2] - 0.75).abs() < 1e-9);
    // Explicit take: TAKEVOLPAN <pan> <take volume> <pan law>, default volume 1.
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].vol_pan.len(), 3);
    assert_eq!(item.takes[0].vol_pan[0], 0.0);
    assert_eq!(item.takes[0].vol_pan[1], 1.0);
    assert_eq!(item.takes[0].vol_pan[2], -1.0);
}

#[test]
fn multi_take_export_preserves_rates_and_nonzero_active_index() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Rates".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        // takes = [Rates(1.0), Second(1.0)]; then clip rate 2.0, second take rate 1.5 (combined
        // 3.0), and active switched to the second take (active not first + non-1 rate path).
        let mut second = clip.active_take().clone();
        second.id = crate::state::new_id("take");
        second.name = "Second".to_string();
        second.source_path = Some("C:/audio/b.wav".to_string());
        clip.add_take(second);
        clip.clip_playback_rate = 2.0;
        clip.set_playback_rate(2.0);
        clip.sync_take_from_flat();
        let second_id = clip.takes[1].id.clone();
        clip.switch_active_take(&second_id)
            .expect("second take exists");
        clip.takes[1].playback_rate = 1.5;
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    // The active take (Second) is the default take: PLAYRATE = clip rate x take rate.
    assert_eq!(item.default_take.name, "Second");
    assert!((item.default_take.play_rate[0] - 3.0).abs() < 1e-9);
    // Explicit TAKE blocks hold only the first non-active take, with no SEL mark (the importer
    // falls back to default_take and restores the active choice).
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].name, "Rates");
    assert!((item.takes[0].play_rate[0] - 2.0).abs() < 1e-9);
    assert!(!item.takes[0].selected);
}

#[test]
fn audio_clip_roundtrips_through_reaper_clipboard() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Test Audio".to_string()),
        Some(1.5),
        Some(2.0),
        Some("C:/audio/test.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_source_start_sec(0.25);
        clip.set_source_end_sec(3.0);
        clip.set_playback_rate(1.0);
        clip.set_gain(0.8);
        clip.fade_in_sec = 0.01;
        clip.fade_out_sec = 0.02;
        // This test covers a plain trimmed Clip: turn off add_clip's process-level default Loop,
        // then sync the projection back to the Take authority.
        clip.set_loop_enabled(false);
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    assert_eq!(export.exported_clip_count, 1);
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 1);
    assert_eq!(parsed.tracks[0].items.len(), 1);
    let item = &parsed.tracks[0].items[0];
    assert!((item.position - 1.5).abs() < 1e-9);
    assert!((item.length - 2.0).abs() < 1e-9);
    assert!((item.default_take.s_offs - 0.25).abs() < 1e-9);
    assert_eq!(
        item.default_take.source.as_ref().unwrap().file_path,
        "C:/audio/test.wav"
    );
}

fn source_type_for_path(path: &str) -> String {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Source Type Test".to_string()),
        Some(0.0),
        Some(1.0),
        Some(path.to_string()),
        Default::default(),
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    parsed.tracks[0].items[0]
        .default_take
        .source
        .as_ref()
        .unwrap()
        .source_type
        .clone()
}

#[test]
fn audio_source_type_follows_reaper_clipboard_conventions() {
    assert_eq!(source_type_for_path("C:/audio/song.wav"), "WAVE");
    assert_eq!(source_type_for_path("C:/audio/song.MP3"), "MP3");
    assert_eq!(source_type_for_path("C:/audio/song.flac"), "FLAC");
    assert_eq!(source_type_for_path("C:/video/movie.mp4"), "VIDEO");
    assert_eq!(source_type_for_path("C:/video/movie.mkv"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song.wma"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song.ogg"), "VIDEO");
    assert_eq!(source_type_for_path("C:/audio/song"), "VIDEO");
}

#[test]
fn midi_clip_roundtrips_through_reaper_clipboard() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Test MIDI".to_string()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_midi_note_data(Some(vec![MidiNoteEvent {
            start_sec: 0.5,
            end_sec: 1.0,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }]));
        clip.set_source_path(None);
        // MIDI content is on the projection; sync it back for export.
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    assert_eq!(export.exported_clip_count, 1);
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    let source = item.default_take.source.as_ref().unwrap();
    assert_eq!(source.source_type, "MIDI");
    assert!(!source.midi_source.as_ref().unwrap().events.is_empty());
}

#[test]
fn unsupported_clip_is_skipped() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("No source".to_string()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_source_path(None);
        clip.set_midi_note_data(None);
    }
    let result = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new());
    assert!(result.is_err());
}

#[test]
fn looping_clip_roundtrips_loop_flag_and_section_window() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Looped".to_string()),
        Some(0.0),
        Some(6.0),
        Some("C:/audio/loop.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_duration_sec(Some(4.0));
        // The loop window is a sub-range of the media: export must use SECTION, or REAPER wraps
        // at the media end instead of the window end.
        clip.set_source_start_sec(1.0);
        clip.set_source_end_sec(3.0);
        clip.set_playback_rate(1.0);
        clip.set_loop_enabled(true);
        clip.sync_take_from_flat();
    }

    let export =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &BTreeMap::new())
            .unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(item.is_loop, "loop flag must be exported");
    let source = item.default_take.source.as_ref().unwrap();
    // Forward Loop = plain SOURCE + SOFFS (entry anchor): native Loop wraps over the whole media.
    assert_eq!(source.source_type, "WAVE");
    assert!((item.default_take.s_offs - 1.0).abs() < 1e-9);

    // A non-Loop clip with the same window must not infer LOOP.
    {
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .expect("clip exists");
        clip.set_loop_enabled(false);
        clip.length_sec = 2.0;
        // Sync discipline: write the projection back to the Take authority after changing it.
        clip.sync_take_from_flat();
    }
    let export2 =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &BTreeMap::new())
            .unwrap();
    let parsed2 = parse_for_test(&export2.bytes);
    let item2 = &parsed2.tracks[0].items[0];
    assert!(!item2.is_loop, "short non-loop clip must not infer loop");
    assert_eq!(
        item2.default_take.source.as_ref().unwrap().source_type,
        "WAVE"
    );
}

#[test]
fn negative_soffs_silence_tail_roundtrips() {
    // LENGTH covers the whole visible range. Export must keep negative SOFFS and LOOP 0 verbatim
    // (no inferring LOOP from a silent tail, no clamping SOFFS to 0).
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Left Extended".to_string()),
        Some(20.0),
        Some(16.81342267992402),
        Some("C:/audio/Vocal-1-3.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_duration_sec(Some(15.25232042998004));
        clip.set_source_start_sec(-1.56110224994398);
        clip.set_source_end_sec(15.25232042998004);
        clip.set_playback_rate(1.0);
        clip.set_loop_enabled(false);
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(
        (item.default_take.s_offs - (-1.56110224994398)).abs() < 1e-9,
        "negative SOFFS must survive export verbatim, got {}",
        item.default_take.s_offs
    );
    assert!(!item.is_loop, "silence-tail non-loop clip must stay LOOP 0");
    assert!((item.length - 16.81342267992402).abs() < 1e-9);
}

#[test]
fn reversed_clip_exports_the_host_own_mirror_encoding() {
    // Reverse (non-Loop): `MODE 3` + mirrored `SOFFS = D - forward end` + `LENGTH = span`.
    // Fixture: media 10 s, forward window [2, 5) => SOFFS = 10 - 5 = 5.
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Reversed".to_string()),
        Some(0.0),
        Some(3.0),
        Some("C:/audio/reverse.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_duration_sec(Some(10.0));
        clip.set_reversed(true);
        clip.set_loop_enabled(false);
        clip.set_source_start_sec(2.0);
        clip.set_source_end_sec(5.0);
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    let source = item.default_take.source.as_ref().unwrap();
    assert_eq!(
        source.section_mode,
        hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
            | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED
    );
    assert_eq!(source.section_start_sec, Some(0.0));
    assert!((source.section_length_sec.unwrap_or(-1.0) - 3.0).abs() < 1e-9);
    assert!(
        (item.default_take.s_offs - 5.0).abs() < 1e-9,
        "镜像起点必须是 D − 正向终点 = 5，got {}",
        item.default_take.s_offs
    );
}

/// The u domain is playback time, not media time: for a clip with source start 30 s, `SOFFS`
/// sits at media time 30 s while PITCHENV points still run from `u = 0` to `length x rate`.
#[test]
fn pitch_envelope_stays_in_playback_time_when_the_source_starts_late() {
    let mut timeline = TimelineState::default();
    // Pitch curves are gated by the root track Compose (`TimelineState::default()` is off).
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Late".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/late.wav".to_string()),
        Default::default(),
    );
    {
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .expect("clip exists");
        clip.set_duration_sec(Some(60.0));
        clip.set_source_start_sec(30.0);
        clip.set_source_end_sec(32.0);
        clip.set_playback_rate(1.0);
        clip.sync_take_from_flat();
    }
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 400],
            pitch_edit: vec![62.0; 400],
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );

    // Curves must be fed explicitly: `build_reaper_clipboard` does not compute parameter lines
    // (default `ClipExportCurves::default()` = no pitch = no PITCHENV).
    let clip = timeline
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .expect("clip exists");
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(curves.pitch_offset.is_some(), "夹具必须带音高曲线");
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(clip_id.clone(), curves);

    let export =
        build_reaper_clipboard(&timeline, std::slice::from_ref(&clip_id), &curves_by_clip).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(
        (item.default_take.s_offs - 30.0).abs() < 1e-9,
        "SOFFS 必须落在媒体时间 30 s，got {}",
        item.default_take.s_offs
    );
    let env = item
        .default_take
        .envelopes
        .iter()
        .find(|env| env.env_type == "PITCHENV")
        .expect("PITCHENV");
    assert!(
        env.points[0][0].abs() < 1e-9,
        "首点必须是 u=0：源起点不得进入坐标"
    );
    assert!(
        (env.points[1][0] - 2.0).abs() < 1e-9,
        "末点 = 长度 × 速率 = 2，got {}",
        env.points[1][0]
    );
}

#[test]
fn reversed_loop_clip_exports_whole_file_section_with_anchor() {
    // Reverse + Loop: SECTION covers the whole media file (wrap domain); SOFFS carries the
    // reverse phase anchor: SOFFS = D - floor_mod(min(source_end, D), D).
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Reversed Loop".to_string()),
        Some(0.0),
        Some(6.0),
        Some("C:/audio/loop.wav".to_string()),
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_duration_sec(Some(4.0));
        clip.set_reversed(true);
        clip.set_loop_enabled(true);
        // Wrapped window from split (start > end): the engine only uses
        // floor_mod(min(source_end, D), D) as the reverse anchor.
        clip.set_source_start_sec(3.0);
        clip.set_source_end_sec(1.0);
        clip.sync_take_from_flat();
    }

    let export = build_reaper_clipboard(&timeline, &[clip_id], &BTreeMap::new()).unwrap();
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!(item.is_loop, "loop flag must be exported");
    let source = item.default_take.source.as_ref().unwrap();
    // The host's own encoding: `MODE 3` (whole media + reverse) + mirrored SOFFS.
    assert_eq!(
        source.section_mode,
        hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
            | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
        "倒放必须写成 MODE 3（读侧的证据见 take_geometry 的模块文档）"
    );
    assert_eq!(
        source.section_start_sec,
        Some(0.0),
        "MODE 3 下 STARTPOS 不参与解算，宿主自己写 0"
    );
    // phi = mod(min(1, 4), 4) = 1 => SOFFS = 4 - 1 = 3, LENGTH = wrap span phi.
    assert!(
        (item.default_take.s_offs - 3.0).abs() < 1e-9,
        "reverse anchor phase must round-trip, got {}",
        item.default_take.s_offs
    );
    assert!(
        (source.section_length_sec.unwrap_or(-1.0) - 1.0).abs() < 1e-9,
        "LENGTH 必须是正向跨度（= 锚点），got {:?}",
        source.section_length_sec
    );

    // The importer restores the anchor by the same convention: anchor = D - SOFFS = 1 = phi.
    let anchor = 4.0 - item.default_take.s_offs;
    assert!((anchor - 1.0).abs() < 1e-9);
}

// ─── parameter lines to envelope export ───

#[test]
fn reaper_export_track_order_follows_display_order_after_drag() {
    // Export after drag reordering: the clipboard TRACK order follows display order (tracks Vec
    // order, normalize_track_vec invariant), not creation order.
    let mut timeline = TimelineState::default();
    let track_a = timeline.tracks[0].id.clone();
    let track_b = timeline.add_track(Some("B".into()), None, None);
    let clip_a = timeline.add_clip(
        Some(track_a),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let clip_b = timeline.add_clip(
        Some(track_b.clone()),
        Some("B".into()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/b.wav".into()),
        Default::default(),
    );

    // Drag: B moves to the top.
    timeline.move_track(&track_b, 0, None);
    assert_eq!(timeline.tracks[0].id, track_b, "Vec 顺序反映拖拽");

    let export =
        build_reaper_clipboard(&timeline, &[clip_a, clip_b], &BTreeMap::new()).expect("export");
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 2);
    // The first TRACK = track B, first in display order.
    assert_eq!(
        parsed.tracks[0].items[0]
            .default_take
            .source
            .as_ref()
            .unwrap()
            .file_path,
        "C:/audio/b.wav"
    );
    assert_eq!(
        parsed.tracks[1].items[0]
            .default_take
            .source
            .as_ref()
            .unwrap()
            .file_path,
        "C:/audio/a.wav"
    );
}

fn pitch_values(values: &[f32]) -> Vec<f32> {
    values.to_vec()
}

#[test]
fn simplify_breakpoints_rules() {
    let fp = 0.005f64;
    // All default (samples == default 1.0): empty table.
    let default_samples: Vec<(f64, f64)> = (0..400).map(|i| (i as f64 * fp, 1.0)).collect();
    assert!(simplify_breakpoints(&default_samples, 0.0, 2.0, 1.0, 0.005).is_empty());
    // Flat non-default: exactly 2 endpoints.
    let flat: Vec<(f64, f64)> = (0..400).map(|i| (i as f64 * fp, 0.8)).collect();
    let out = simplify_breakpoints(&flat, 0.0, 2.0, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    assert!(out[0].0.abs() < 1e-9 && (out[0].1 - 0.8).abs() < 1e-9);
    assert!((out[1].0 - 2.0).abs() < 1e-9);
    // Linear ramp: exactly 2 endpoints (middle points all lie on the line within tolerance).
    let line: Vec<(f64, f64)> = (0..400)
        .map(|i| {
            let t = i as f64 * fp;
            (t, 1.0 - t / 2.0)
        })
        .collect();
    let out = simplify_breakpoints(&line, 0.0, 2.0, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    // Polyline: only breakpoints (slope changes) + endpoints.
    let bent: Vec<(f64, f64)> = (0..400)
        .map(|i| {
            let t = i as f64 * fp;
            (t, if t < 1.0 { t } else { 2.0 - t })
        })
        .collect();
    let out = simplify_breakpoints(&bent, 0.0, 2.0, 1.0, 0.005);
    // Slope flips at t=1: expect (0,0) (~1,~1) (2,~0) (endpoints forced).
    assert!(out.len() <= 4, "折点数量应精简，实际 {:?}", out);
    assert!(out
        .iter()
        .any(|(t, v)| (t - 1.0).abs() < 0.02 && (v - 1.0).abs() < 0.02));
}

#[test]
fn simplify_breakpoints_single_sample_and_prefix_regression() {
    // Single non-default sample: must not panic (samples[1] was out of bounds); two endpoints.
    let out = simplify_breakpoints(&[(0.005, 0.8)], 0.0, 0.02, 1.0, 0.005);
    assert_eq!(out.len(), 2);
    assert!((out[0].1 - 0.8).abs() < 1e-9 && (out[1].1 - 0.8).abs() < 1e-9);
    assert!((out[1].0 - 0.02).abs() < 1e-9);
    // Long linear prefix + end breakpoint: the O(n) fast path misses (not fully linear), but the
    // linear part must be covered by one chord and stay valid (no per-point output).
    let fp = 0.005f64;
    let n = 20_000usize;
    let samples: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let t = i as f64 * fp;
            let v = if t < 90.0 {
                t / 90.0
            } else {
                1.0 - (t - 90.0) / 10.0
            };
            (t, v)
        })
        .collect();
    let out = simplify_breakpoints(&samples, 0.0, 100.0, 0.0, 0.005);
    assert!(out.len() <= 6, "长线性前缀应精简，实际 {}", out.len());
    assert_eq!(out.first().unwrap().0, 0.0);
    assert!((out.last().unwrap().0 - 100.0).abs() < 1e-9);
}

#[test]
fn pitch_env_zero_frames_mean_no_correction() {
    // Frames with original/current pitch 0 give offset 0 ("no correction"), never bridged from
    // neighbouring voiced frames.
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id.clone()),
        Some("Zero".to_string()),
        Some(0.0),
        Some(0.015),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    // 3 frames (5 ms): orig [60, 0, 60], edit [62, 62, 0] => offsets [2, 0, 0].
    timeline.params_by_root_track.insert(
        track_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0, 0.0, 60.0],
            pitch_edit: vec![62.0, 62.0, 0.0],
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let result =
        hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
            .expect("offsets");
    assert_eq!(result.offsets, vec![2.0, 0.0, 0.0]);
}

#[test]
fn clip_in_track_group_resolves_root_track_curves() {
    // A clip inside a track group: parameter lines live in the root track entry, so the curve
    // view must hit via resolve_root_track_id (a fragment timeline lost group envelopes).
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    // Pitch export is gated by root track Compose: resolving the root requires it to be on.
    timeline.tracks[0].compose_enabled = true;
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Grouped".to_string()),
        Some(0.0),
        Some(0.05),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 10],
            pitch_edit: vec![61.0; 10],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert("volume".to_string(), vec![0.5f32; 10]);
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(curves.pitch_offset.is_some(), "音高偏移经根轨道解析命中");
    assert!(curves.volume.is_some(), "音量曲线经根轨道解析命中");
    assert!(
        (curves.pitch_offset.as_ref().unwrap()[0] - 1.0).abs() < 1e-6,
        "偏移 = pitch_edit − pitch_orig = 1"
    );
    assert!((curves.volume.as_ref().unwrap()[0] - 0.5).abs() < 1e-6);
}

#[test]
fn reaper_pitch_export_gated_by_root_track_compose() {
    // Compose gate: without root Compose no pitch is converted or output (pitch_offset = None,
    // no PITCHENV); volume/pan curves are unaffected. Child clips follow the root track: child
    // off / root on still exports, child on / root off does not.
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    // Child compose=false: the verdict must trace the root track, not the child.
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let child_clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Child Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let root_clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Root Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    timeline.params_by_root_track.insert(
        root_id.clone(),
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 4],
            pitch_edit: vec![61.0; 4],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert("volume".to_string(), vec![0.5f32; 4]);
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );

    // Root compose=off: clips on root and child export no pitch, volume as usual.
    for clip_id in [child_clip_id.as_str(), root_clip_id.as_str()] {
        let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
        let curves = build_clip_export_curves(&timeline, clip);
        assert!(
            curves.pitch_offset.is_none(),
            "根轨 compose=off 时 clip {clip_id} 不得导出音高偏移"
        );
        assert!(
            curves.volume.is_some(),
            "音量/声像曲线不受 compose 门控影响"
        );
    }

    // Root compose=on: child clips (own compose=false) still export pitch (root only).
    timeline.tracks[0].compose_enabled = true;
    let clip = timeline
        .clips
        .iter()
        .find(|c| c.id == child_clip_id)
        .unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(
        curves.pitch_offset.is_some(),
        "根轨 compose=on 时子轨 clip 正常导出音高偏移"
    );

    // Root compose=off, child compose=on: still not exported (root only).
    timeline.tracks[0].compose_enabled = false;
    if let Some(child) = timeline.tracks.iter_mut().find(|t| t.id == "child_track_t") {
        child.compose_enabled = true;
    }
    let clip = timeline
        .clips
        .iter()
        .find(|c| c.id == child_clip_id)
        .unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    assert!(
        curves.pitch_offset.is_none(),
        "子轨自身 compose=on 不能越过根轨道的门控"
    );
}

#[test]
fn export_pitch_offsets_fold_child_scale_and_cents_offsets() {
    // Child cents offset +50 (= +0.5 semitone) applies to the edited pitch: orig 60, edit 62 =>
    // effective 62.5 => offset 2.5.
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Child Clip".to_string()),
        Some(0.0),
        Some(0.01),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0, 60.0],
            pitch_edit: vec![62.0, 62.0],
            pitch_edit_user_modified: true,
            extra_curves: {
                let mut curves = std::collections::HashMap::new();
                curves.insert(
                    "child_pitch_offset_cents@child_track_t".to_string(),
                    vec![50.0f32, 50.0],
                );
                curves
            },
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let result =
        hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
            .expect("offsets");
    assert_eq!(result.offsets, vec![2.5, 2.5]);
}

#[test]
fn pitch_env_u_coordinates_scale_with_combined_rate_and_forces_endpoints() {
    // Clip 2 s, combined rate 0.5 => u domain 0..1; linear offset +1 -> -1. Endpoints forced
    // (u=0 and u_end always exist); a linear part has only 2 points.
    let n = 400usize;
    let offsets: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 * 0.005;
            (1.0 - t) as f32 // (0,+1) to (2,-1), linear
        })
        .collect();
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(offsets),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 0.5).expect("envelope");
    assert_eq!(env.env_type, "PITCHENV");
    assert_eq!(env.points.len(), 2, "线性段只留端点");
    // u = t x rate: t=0 gives u=0; t=2 gives u=1.
    assert!((env.points[0][0]).abs() < 1e-9);
    assert!((env.points[1][0] - 1.0).abs() < 1e-9);
    // Values: +1 / ~-1 (last frame 1.995 s hold, error within the tolerance).
    assert!((env.points[0][1] - 1.0).abs() < 1e-6);
    assert!((env.points[1][1] + 1.0).abs() < 0.02);
    // DEFSHAPE display range = max(3, ceil(max|offset|)).
    assert_eq!(env.def_shape.as_ref().map(|s| s[1]), Some(3.0));
}

#[test]
fn pitch_env_values_are_not_clamped() {
    // REAPER PIT envelope values have no limits: a flat +30 is written as is.
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(pitch_values(&[30.0; 400])),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 1.0).expect("envelope");
    assert_eq!(env.points.len(), 2);
    assert!((env.points[0][1] - 30.0).abs() < 1e-6, "值不钳制");
    assert!((env.points[1][1] - 30.0).abs() < 1e-6);
    // The DEFSHAPE range grows with the value (30 > 3).
    assert_eq!(env.def_shape.as_ref().map(|s| s[1]), Some(30.0));
}

#[test]
fn pitch_env_skipped_when_all_default() {
    // All-zero offsets (= no correction anywhere): no envelope written.
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(pitch_values(&[0.0; 400])),
        volume: None,
        pan: None,
    };
    assert!(build_take_pitch_envelope(&curves, 2.0, 1.0).is_none());
}

#[test]
fn pitch_env_keeps_zero_frames_unbridged() {
    // First frame original pitch 0 (silent): offset 0 as an explicit point, never bridged to +2.
    let mut values = vec![0.0f32; 400];
    for slot in values.iter_mut().skip(1) {
        *slot = 2.0;
    }
    let curves = ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(values),
        volume: None,
        pan: None,
    };
    let env = build_take_pitch_envelope(&curves, 2.0, 1.0).expect("envelope");
    assert!(
        (env.points[0][1]).abs() < 1e-9,
        "端点 u=0 处偏移必须为 0，实际 {}",
        env.points[0][1]
    );
    // Then explicitly rises to +2 and holds to the end.
    assert!((env.points[1][1] - 2.0).abs() < 1e-6);
    // The writer only writes: upstream `build_clip_export_curves` fills unrecognised frames, so
    // real exports rarely see such curves. This pins the writer contract: a 0 is written as 0.
}

/// Consonant gaps no longer drop to 0: the filled envelope follows the neighbourhood.
///
/// Regression: export used to write frames with `pitch_orig == 0` as explicit 0 points,
/// giving REAPER a `+2 -> 0 -> +2` polyline. Filling acts only at the export boundary.
#[test]
fn a_consonant_gap_no_longer_dips_to_zero() {
    let mut timeline = TimelineState::default();
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Consonant".to_string()),
        Some(0.0),
        Some(0.2),
        Some("C:/audio/voice.wav".to_string()),
        Default::default(),
    );
    // 40 frames = 0.2 s: frames 10..16 are a 6-frame (30 ms) consonant without F0 (threshold).
    let mut pitch_orig = vec![60.0f32; 40];
    let mut pitch_edit = vec![62.0f32; 40];
    for frame in 10..16 {
        pitch_orig[frame] = 0.0;
        pitch_edit[frame] = 0.0;
    }
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig,
            pitch_edit,
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    let values = curves.pitch_offset.clone().expect("pitch curve");
    assert_eq!(values.len(), 40);
    assert!(
        values[10..16]
            .iter()
            .all(|value| (value - 2.0).abs() < 1e-6),
        "辅音间隙必须被填成邻域值，实际 {:?}",
        &values[10..16]
    );
    // The whole curve is now a flat +2 => exactly 2 endpoints and no 0 point.
    let env = build_take_pitch_envelope(&curves, 0.2, 1.0).expect("envelope");
    assert_eq!(env.points.len(), 2, "{:?}", env.points);
    assert!(
        env.points.iter().all(|point| point[1] > 1.9),
        "包络里不得出现由 unvoiced 造成的 0 点：{:?}",
        env.points
    );
}

// ─── regression insurance for unrecognised-frame filling ────────────────

/// Export fixture: one root track (Compose on) + one clip + given orig/edit lines.
/// `length_sec` is derived from the orig length: the window is exactly `orig.len()` frames.
fn pitch_timeline(orig: Vec<f32>, edit: Vec<f32>) -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    timeline.tracks[0].compose_enabled = true;
    let root_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("Pitch".to_string()),
        Some(0.0),
        Some(orig.len() as f64 * 0.005),
        Some("C:/audio/voice.wav".to_string()),
        Default::default(),
    );
    timeline.params_by_root_track.insert(
        root_id,
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: orig,
            pitch_edit: edit,
            pitch_edit_user_modified: true,
            ..crate::state::TrackParamsState::default()
        },
    );
    (timeline, clip_id)
}

fn policy_for(fill: UnvoicedFill) -> UnvoicedFillPolicy {
    UnvoicedFillPolicy::for_frame_period(fill, 5.0)
}

/// The `zero` tier must equal "no filling at all" point by point (a regression switch). It
/// compares `points` (the final `Vec<Vec<f64>>`), not formatted strings, which hide 1e-17.
#[test]
fn the_zero_policy_exports_the_same_points_as_before_the_fill() {
    let mut orig = vec![60.0f32; 40];
    let mut edit = vec![62.0f32; 40];
    for frame in 10..16 {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();

    let raw = hifishifter_kernel::pitch_editing::compute_clip_export_pitch_offsets(&timeline, clip)
        .expect("offsets")
        .offsets;
    let zero = hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
        &timeline,
        clip,
        &policy_for(UnvoicedFill::Zero),
    )
    .expect("filled");
    assert_eq!(zero, raw, "zero 档必须逐元素等于不填充");

    let envelope = |values: Vec<f32>| {
        build_take_pitch_envelope(
            &ClipExportCurves {
                frame_period_ms: 5.0,
                pitch_offset: Some(values),
                volume: None,
                pan: None,
            },
            0.2,
            1.0,
        )
        .expect("envelope")
    };
    assert_eq!(
        envelope(zero).points,
        envelope(raw).points,
        "zero 档写出的点必须与改动前逐点相同"
    );
}

/// Filling must not raise the breakpoint budget (5.5): `bridge` has at most `zero` points.
#[test]
fn filling_never_increases_the_envelope_point_count() {
    // "Whole sentence vocal" shape: slowly rising pitch + unvoiced gaps of varied length.
    let frames = 400usize;
    let mut orig = vec![60.0f32; frames];
    let mut edit: Vec<f32> = (0..frames).map(|i| 60.0 + i as f32 * 0.01).collect();
    for (start, len) in [(20usize, 4usize), (60, 8), (150, 40), (300, 3)] {
        for frame in start..start + len {
            orig[frame] = 0.0;
            edit[frame] = 0.0;
        }
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let count = |fill: UnvoicedFill| {
        let values = hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
            &timeline,
            clip,
            &policy_for(fill),
        )
        .expect("filled");
        build_take_pitch_envelope(
            &ClipExportCurves {
                frame_period_ms: 5.0,
                pitch_offset: Some(values),
                volume: None,
                pan: None,
            },
            2.0,
            1.0,
        )
        .map_or(0, |env| env.points.len())
    };
    assert!(
        count(UnvoicedFill::Bridge) <= count(UnvoicedFill::Zero),
        "填充把断点从 {} 涨到 {}",
        count(UnvoicedFill::Zero),
        count(UnvoicedFill::Bridge)
    );
}

/// Forced endpoints must survive filling: after leading/trailing unvoiced runs are held, the
/// envelope still runs from `u = 0` to `u = length x rate`.
#[test]
fn the_forced_endpoints_survive_the_fill() {
    // The first and last 6 frames are unvoiced (consonant + trailing breath).
    let frames = 100usize;
    let mut orig = vec![60.0f32; frames];
    let mut edit = vec![62.0f32; frames];
    for frame in 0..6 {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    for frame in frames - 6..frames {
        orig[frame] = 0.0;
        edit[frame] = 0.0;
    }
    let (timeline, clip_id) = pitch_timeline(orig, edit);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    // 0.5 s x 0.5 rate => u domain 0..0.25.
    let env = build_take_pitch_envelope(&curves, 0.5, 0.5).expect("envelope");
    let first = env.points.first().expect("first point");
    let last = env.points.last().expect("last point");
    assert!(first[0].abs() < 1e-9, "首点必须在 u = 0，实际 {}", first[0]);
    assert!(
        (last[0] - 0.25).abs() < 1e-9,
        "末点必须在 u = 长度 × 速率 = 0.25，实际 {}",
        last[0]
    );
    // The leading unvoiced run is held at +2 (not back to 0).
    assert!((first[1] - 2.0).abs() < 1e-6, "段首必须 hold 邻域值");
}

/// An all-unvoiced curve (all 0) has no fill source, so no envelope is written (filling must
/// not turn "no envelope" into a flat one on a never-edited clip).
#[test]
fn a_clip_whose_curve_is_all_zero_still_writes_no_envelope() {
    let (timeline, clip_id) = pitch_timeline(vec![0.0; 40], vec![0.0; 40]);
    let clip = timeline.clips.iter().find(|c| c.id == clip_id).unwrap();
    let curves = build_clip_export_curves(&timeline, clip);
    let values = curves.pitch_offset.clone().expect("曲线仍在（全 0）");
    assert!(
        values.iter().all(|value| *value == 0.0),
        "没有可填的来源时不得凭空造值：{values:?}"
    );
    assert!(
        build_take_pitch_envelope(&curves, 0.2, 1.0).is_none(),
        "全 0 曲线不得因为填充而写出包络"
    );
}

#[test]
fn pitch_env_u_domain_independent_of_clip_position() {
    // The Take envelope u is playback time x rate (not media file time), independent of the
    // project position: a clip at 45 s exports identically to one at 0 s (PT 0..len x rate),
    // endpoints forced at item start/end.
    let make_curves = |values: Vec<f32>| ClipExportCurves {
        frame_period_ms: 5.0,
        pitch_offset: Some(values),
        volume: None,
        pan: None,
    };
    let env_at_0 = build_take_pitch_envelope(&make_curves(pitch_values(&[1.0; 400])), 2.0, 1.0)
        .expect("envelope at 0");
    let env_at_45 = build_take_pitch_envelope(&make_curves(pitch_values(&[1.0; 400])), 2.0, 1.0)
        .expect("envelope at 45");
    assert_eq!(env_at_0.points, env_at_45.points, "u 域与工程位置无关");
    assert!(
        (env_at_45.points[0][0]).abs() < 1e-9,
        "起点 = item 起点 u=0"
    );
    assert!(
        (env_at_45.points[1][0] - 2.0).abs() < 1e-9,
        "终点 = item 终点 u=len×rate"
    );
}

#[test]
fn envseg_seg_range_uses_project_absolute_positions() {
    // Native clipboard semantics: SEG_RANGE = [start s, end s, start QN, end QN] (same base as
    // item POSITION); PT position and the 8th field QN are project-absolute. Relative PT would
    // land envelope points near the project start for clips at non-zero positions.
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Abs45".to_string()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let item = &parsed.tracks[0].items[0];
    assert!((item.position - 45.0).abs() < 1e-9, "item POSITION 绝对");
    assert!(
        item.position_qn
            .map(|qn| (qn - 90.0).abs() < 1e-9)
            .unwrap_or(false),
        "双时基 POSITION QN（bpm 120 → 45s = 90 QN）"
    );
    let seg = &parsed.tracks[0].envelopes[0];
    let range = seg.seg_range.as_ref().unwrap();
    assert!(
        (range[0] - 45.0).abs() < 1e-9,
        "SEG_RANGE[0] 必须为工程绝对位置 45，实际 {}",
        range[0]
    );
    assert!(
        (range[1] - 47.0).abs() < 1e-9,
        "SEG_RANGE[1] 为**终点**（45+2=47），实际 {}",
        range[1]
    );
    // QN fields share the base (bpm 120 = 2 QN/s): start 90, end 94.
    assert!((range[2] - 90.0).abs() < 1e-9);
    assert!((range[3] - 94.0).abs() < 1e-9);
    // PT absolute: 45 to 47 (8th field absolute QN 90 to 94).
    assert!((seg.points[0][0] - 45.0).abs() < 1e-9);
    assert!((seg.points[1][0] - 47.0).abs() < 1e-9);
    assert!((seg.points[0][7] - 90.0).abs() < 1e-9);
    assert!((seg.points[1][7] - 94.0).abs() < 1e-9);
}

#[test]
fn pan_envelope_export_flips_sign_for_reaper() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("PanSign".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut pan = vec![0.0f32; 400];
    for (i, value) in pan.iter_mut().enumerate() {
        *value = -1.0 + 2.0 * (i as f32 / 399.0);
    }
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: None,
            pan: Some(pan),
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let env = parsed.tracks[0]
        .envelopes
        .iter()
        .find(|env| env.env_type == "PANENV2")
        .expect("PANENV2");
    assert!((env.points[0][1] - 1.0).abs() < 1e-6, "HS -1 → REAPER +1");
    assert!(
        env.points[1][1] < -0.99,
        "HS +1 → REAPER -1，实际 {}",
        env.points[1][1]
    );
}

#[test]
fn pan_export_import_round_trip_preserves_hifi_values() {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("PanRoundTrip".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut pan = vec![0.0f32; 400];
    for (i, value) in pan.iter_mut().enumerate() {
        *value = -0.75 + 1.5 * (i as f32 / 399.0);
    }
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: None,
            pan: Some(pan.clone()),
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 0.0).expect("re-import");
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .expect("params");
    let imported = params.extra_curves.get("pan").expect("pan curve");
    for (i, expected) in pan.iter().enumerate() {
        assert!(
            (imported[i] - expected).abs() < 1e-5,
            "frame {i}: {} vs {}",
            imported[i],
            expected
        );
    }
}

#[test]
fn envseg_export_writes_seg_range_and_dual_timebase_points() {
    // Volume curve flat 0.8 (fader 1.0): VOLENV2 segment of 2 points; bpm 120 => QN = s x 2;
    // segment range = clip span [0, 2].
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("EnvSeg".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let track = &parsed.tracks[0];
    assert_eq!(track.envelopes.len(), 1, "一条 VOLENV2 段");
    let seg = &track.envelopes[0];
    assert_eq!(seg.env_type, "VOLENV2");
    // SEG_RANGE = [start, end, start_qn, end_qn], bpm 120 => qn = x2.
    let range = seg.seg_range.as_ref().unwrap();
    assert!(range[0].abs() < 1e-9);
    assert!((range[1] - 2.0).abs() < 1e-9);
    assert!((range[3] - 4.0).abs() < 1e-9);
    // Flat non-default: exactly 2 endpoints; 8-value PT; value = fader x curve = 0.8.
    assert_eq!(seg.points.len(), 2);
    assert_eq!(seg.points[0].len(), 8);
    assert!((seg.points[0][1] - 0.8).abs() < 1e-6);
    assert!((seg.points[1][1] - 0.8).abs() < 1e-6);
    assert!((seg.points[1][0] - 2.0).abs() < 1e-6);
    assert!((seg.points[1][7] - 4.0).abs() < 1e-6, "末位 QN 值");
}

#[test]
fn envelope_round_trip_aligns_first_position_to_paste_cursor() {
    // Export clip @45 s, paste at cursor 10 s: the importer aligns the first data time
    // (min item POSITION = 45) to the cursor (time_offset = -35); item and ENVSEG shift together
    // so the envelope lands in [10, 12].
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Offset45".into()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: Some(pitch_values(&[1.0; 400])),
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    // Export side: absolute position.
    assert!((parsed.tracks[0].items[0].position - 45.0).abs() < 1e-9);

    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 10.0).expect("re-import");
    let clip = &result.timeline.clips[0];
    assert!(
        (clip.start_sec - 10.0).abs() < 1e-6,
        "首个时间位置对齐光标（45 → 10），实际 {}",
        clip.start_sec
    );
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .unwrap();
    let fp = 0.005f64;
    let volume = params.extra_curves.get("volume").expect("volume");
    assert!(
        (volume[(10.0 / fp) as usize] - 0.8).abs() < 1e-3,
        "包络随 item 平移"
    );
    assert!((volume[(12.0 / fp) as usize] - 0.8).abs() < 1e-3);
    assert!(
        (volume[(5.0 / fp) as usize] - 1.0).abs() < 1e-6,
        "段外保持默认"
    );
    let pending = params.pending_pitch_offset.as_ref().expect("pending");
    assert!(
        (pending[(10.0 / fp) as usize] - 1.0).abs() < 1e-3,
        "音高包络随 item 平移"
    );
}

#[test]
fn envseg_qn_fields_follow_tempo_map() {
    // Tempo change: 0-10 s @ 120 BPM (2 QN/s), 60 BPM from 10 s (1 QN/s). Segment [10, 12]:
    // start_qn = 20; span_qn = QN(12) - QN(10) = 2 (constant-BPM conversion would give 4).
    let mut timeline = TimelineState::default();
    timeline.bpm = 120.0;
    timeline.tempo_map = Some(vec![
        crate::state::TempoPointData {
            id: "tp0".to_string(),
            position_sec: 0.0,
            bpm: 120.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
        crate::state::TempoPointData {
            id: "tp1".to_string(),
            position_sec: 10.0,
            bpm: 60.0,
            numerator: None,
            denominator: None,
            scale: None,
        },
    ]);
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Tempo".into()),
        Some(10.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );

    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let range = parsed.tracks[0].envelopes[0].seg_range.as_ref().unwrap();
    assert!((range[0] - 10.0).abs() < 1e-9);
    assert!((range[1] - 12.0).abs() < 1e-9, "终点 = 10+2");
    assert!(
        (range[2] - 20.0).abs() < 1e-6,
        "start_qn = 前 10s 的 120 BPM 积分 = 20 QN，实际 {}",
        range[2]
    );
    assert!(
        (range[3] - 22.0).abs() < 1e-6,
        "end_qn = QN(12) = 20 + 2，实际 {}",
        range[3]
    );
    // PT 8th field (absolute QN): 20 to 22.
    let points = &parsed.tracks[0].envelopes[0].points;
    assert!((points[0][7] - 20.0).abs() < 1e-6);
    assert!((points[1][7] - 22.0).abs() < 1e-6);
}

#[test]
fn envseg_multi_clip_segments_match_native_sample_layout() {
    // Native sample layout (one ENVSEG per item, SEG_RANGE == item POSITION, one trailing
    // TRACKSKIP): two non-adjacent clips on one track give two independent segments, absolute.
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_a = timeline.add_clip(
        Some(track_id.clone()),
        Some("Vocal-5".into()),
        Some(45.0),
        Some(3.824),
        Some("C:/audio/v5.wav".into()),
        Default::default(),
    );
    let clip_b = timeline.add_clip(
        Some(track_id),
        Some("Vocal-6".into()),
        Some(49.0),
        Some(3.727),
        Some("C:/audio/v6.wav".into()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_a.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.8; 765]),
            pan: None,
        },
    );
    curves_by_clip.insert(
        clip_b.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![0.6; 746]),
            pan: None,
        },
    );

    let export =
        build_reaper_clipboard(&timeline, &[clip_a, clip_b], &curves_by_clip).expect("export");
    let text = String::from_utf8_lossy(&export.bytes);
    assert_eq!(text.matches("<ENVSEG VOLENV2").count(), 2, "两条 ENVSEG 段");
    let parsed = parse_for_test(&export.bytes);
    assert_eq!(parsed.tracks.len(), 1, "同轨两个 clip → 同一 TRACK 块");
    let segs = &parsed.tracks[0].envelopes;
    assert_eq!(segs.len(), 2);
    // SEG_RANGE = [start s, end s, ...]: start = item project position (45 / 49), end = start +
    // clip length; PT is in project-absolute seconds.
    assert!((segs[0].seg_range.as_ref().unwrap()[0] - 45.0).abs() < 1e-9);
    assert!((segs[1].seg_range.as_ref().unwrap()[0] - 49.0).abs() < 1e-9);
    assert!((segs[0].points[0][0] - 45.0).abs() < 1e-9, "PT 工程绝对");
    assert!((segs[1].points[0][0] - 49.0).abs() < 1e-9, "PT 工程绝对");
    // Exactly one trailing TRACKSKIP.
    assert_eq!(text.matches("TRACKSKIP").count(), 1);
}

#[test]
fn envseg_volume_uses_effective_track_chain_gain() {
    // Group clip: root fader 0.5 x child fader 1.0 = chained gain 0.5; VOLENV2 absolute =
    // 0.5 x curve 1.2 = 0.6.
    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    timeline.tracks[0].volume = 0.5;
    timeline.tracks.push(crate::state::Track {
        id: "child_track_t".to_string(),
        name: "Child".to_string(),
        parent_id: Some(root_id.clone()),
        order: 1,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: crate::state::PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    let clip_id = timeline.add_clip(
        Some("child_track_t".to_string()),
        Some("Chain".to_string()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![1.2; 200]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let seg = &parsed.tracks[0].envelopes[0];
    assert!((seg.points[0][1] - 0.6).abs() < 1e-6, "链式增益 0.5 × 1.2");
}

#[test]
fn envseg_volume_values_scale_with_track_fader() {
    // Fader 0.5 x curve 1.2 = 0.6 (absolute value written into the segment).
    let mut timeline = TimelineState::default();
    timeline.tracks[0].volume = 0.5;
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("Fader".to_string()),
        Some(0.0),
        Some(1.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: None,
            volume: Some(vec![1.2; 200]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);
    let seg = &parsed.tracks[0].envelopes[0];
    assert!((seg.points[0][1] - 0.6).abs() < 1e-6);
}

#[test]
fn envelope_export_round_trips_to_import_curves() {
    // Export (PIT + ENVSEG), re-parse, import, frame-domain offset/curve restored.
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    let clip_id = timeline.add_clip(
        Some(track_id),
        Some("RoundTrip".to_string()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
    );
    let mut curves_by_clip = BTreeMap::new();
    curves_by_clip.insert(
        clip_id.clone(),
        ClipExportCurves {
            frame_period_ms: 5.0,
            pitch_offset: Some(pitch_values(&[1.0; 400])),
            volume: Some(vec![0.8; 400]),
            pan: None,
        },
    );
    let export = build_reaper_clipboard(&timeline, &[clip_id], &curves_by_clip).expect("export");
    let parsed = parse_for_test(&export.bytes);

    // Importer side (target fader 1.0: division unchanged).
    let result =
        crate::reaper_import::test_import_items_for_round_trip(parsed, 0.0).expect("re-import");
    let params = result
        .timeline
        .params_by_root_track
        .values()
        .next()
        .expect("params");
    // PIT +1 => pending offset frames ~ +1.
    let pending = params.pending_pitch_offset.as_ref().expect("pending");
    assert!((pending[0] - 1.0).abs() < 1e-3);
    // ENVSEG +0.8 => volume curve frames ~ 0.8 (fader 1.0, no division).
    let volume = params.extra_curves.get("volume").expect("volume curve");
    assert!((volume[0] - 0.8).abs() < 1e-3);
    assert!((volume[(1.0 / 0.005) as usize] - 0.8).abs() < 1e-3);
}
