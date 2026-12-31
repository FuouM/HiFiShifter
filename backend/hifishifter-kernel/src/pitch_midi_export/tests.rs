use super::*;
use crate::midi_export::MidiExportTrackEntry;
use crate::midi_import::MidiNoteEvent;
use crate::pitch_analysis::{
    SyllableSpan, TakeSyllableAnalysis, SYLLABLE_ALGORITHM, SYLLABLE_ALGORITHM_VERSION,
};
use crate::state::ClipPolicy;
use serde_json::json;

fn root_timeline() -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    let root = timeline.tracks[0].id.clone();
    timeline.ensure_params_for_root(&root);
    (timeline, root)
}

fn add_audio_clip(
    timeline: &mut TimelineState,
    track_id: &str,
    start: f64,
    length: f64,
    source: Option<&str>,
    media_sec: f64,
    source_start: f64,
    source_end: f64,
    rate: f32,
    reversed: bool,
    loop_enabled: bool,
) -> String {
    let clip_id = timeline.add_clip(
        Some(track_id.to_string()),
        Some("Clip".into()),
        Some(start),
        Some(length),
        source.map(str::to_string),
        ClipPolicy::default(),
    );
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .expect("clip inserted");
    clip.duration_frames = Some((media_sec * 48_000.0).round() as u64);
    clip.source_sample_rate = Some(48_000);
    clip.duration_sec = Some(media_sec);
    clip.source_start_sec = source_start;
    clip.source_end_sec = source_end;
    clip.playback_rate = rate;
    clip.reversed = reversed;
    clip.loop_enabled = loop_enabled;
    clip.sync_take_from_flat();
    clip_id
}

fn entry(
    root: &str,
    name: &str,
    start: f64,
    end: f64,
    clip_id: Option<&str>,
) -> MidiExportTrackEntry {
    MidiExportTrackEntry {
        track_id: root.to_string(),
        root_track_id: root.to_string(),
        name: name.to_string(),
        start_sec: start,
        end_sec: end,
        clip_id: clip_id.map(str::to_string),
    }
}

fn planned_for(units: Vec<AudioUnit>) -> Vec<Option<PlannedTrack>> {
    vec![Some(PlannedTrack {
        read: PitchCurveRead {
            values: vec![60.0; 200],
            frame_period_ms: 5.0,
            origin_sec: 0.0,
            basis: PitchBasis::TrackCurve,
        },
        units,
    })]
}

fn unit_coverage(timeline: &TimelineState, track: &MidiExportTrackEntry) -> Vec<(f64, f64)> {
    let units = plan_audio_units(timeline, track, &PitchBasis::TrackCurve, 5.0);
    union_ranges(
        units
            .iter()
            .flat_map(|unit| unit.coverage.iter().copied())
            .collect(),
    )
}

#[test]
fn audio_coverage_is_projection_driven_for_plain_rate_reverse_and_loop() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        2.0,
        3.0,
        Some("C:/missing/plain.wav"),
        20.0,
        10.0,
        13.0,
        1.0,
        false,
        false,
    );
    assert_eq!(
        unit_coverage(&timeline, &entry(&root, "Lead", 0.0, 10.0, None)),
        vec![(2.0, 5.0)]
    );
    assert_eq!(
        unit_coverage(&timeline, &entry(&root, "Lead", 2.5, 4.0, None)),
        vec![(2.5, 4.0)]
    );

    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        2.0,
        2.0,
        Some("C:/missing/rate.wav"),
        20.0,
        10.0,
        14.0,
        2.0,
        false,
        false,
    );
    assert_eq!(
        unit_coverage(&timeline, &entry(&root, "Lead", 0.0, 10.0, None)),
        vec![(2.0, 4.0)]
    );

    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        2.0,
        3.0,
        Some("C:/missing/reverse.wav"),
        12.0,
        8.0,
        12.0,
        1.0,
        true,
        false,
    );
    assert_eq!(
        unit_coverage(&timeline, &entry(&root, "Lead", 0.0, 10.0, None)),
        vec![(2.0, 5.0)]
    );

    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        5.0,
        Some("C:/missing/loop.wav"),
        2.0,
        0.0,
        2.0,
        1.0,
        false,
        true,
    );
    assert_eq!(
        unit_coverage(&timeline, &entry(&root, "Lead", 0.0, 10.0, None)),
        vec![(0.0, 5.0)]
    );
}

#[test]
fn source_less_and_pitch_source_clips_do_not_produce_audio_units() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        2.0,
        None,
        2.0,
        0.0,
        2.0,
        1.0,
        false,
        false,
    );
    assert!(plan_audio_units(
        &timeline,
        &entry(&root, "Lead", 0.0, 2.0, None),
        &PitchBasis::TrackCurve,
        5.0
    )
    .is_empty());

    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        2.0,
        Some("C:/missing/pitch-source.wav"),
        2.0,
        0.0,
        2.0,
        1.0,
        false,
        false,
    );
    {
        let clip = &mut timeline.clips[0];
        clip.takes[0].midi_note_data = Some(vec![MidiNoteEvent {
            start_sec: 0.0,
            end_sec: 1.0,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }]);
    }
    assert!(plan_audio_units(
        &timeline,
        &entry(&root, "Lead", 0.0, 2.0, None),
        &PitchBasis::TrackCurve,
        5.0
    )
    .is_empty());
}

#[test]
fn preview_reports_coverage_windows_and_legacy_tracks_without_running_audio() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        2.0,
        3.0,
        Some("C:/missing/preview.wav"),
        20.0,
        10.0,
        13.0,
        1.0,
        false,
        false,
    );
    let tracks = vec![
        entry(&root, "Lead", 0.0, 10.0, None),
        entry(&root, "Empty", 10.0, 12.0, None),
    ];
    let preview = preview_pitch_midi_export(&timeline, &tracks);
    assert!(preview.ok);
    assert_eq!(preview.total_sec, 12.0);
    assert_eq!(preview.audio_covered_sec, 3.0);
    assert_eq!(preview.audio_uncovered_sec, 9.0);
    assert_eq!(preview.game_unit_count, 1);
    assert_eq!(preview.legacy_unit_count, 1);
    assert_eq!(preview.game_window_count, 1);
    assert_eq!(preview.tracks.len(), 2);
    assert_eq!(preview.tracks[0].audio_covered_sec, 3.0);
    assert_eq!(preview.tracks[1].audio_uncovered_sec, 2.0);
}

#[test]
fn overlapping_game_intervals_trim_without_merging_adjacent_boundaries() {
    assert_eq!(
        trim_overlapping_intervals(vec![(0.0, 1.0), (1.0, 2.0), (0.0, 1.0)]),
        vec![(0.0, 1.0), (1.0, 2.0)]
    );
    assert_eq!(
        trim_overlapping_intervals(vec![(0.0, 1.0), (0.5, 1.5), (1.5, 2.5), (3.0, 4.0),]),
        vec![(0.0, 1.0), (1.0, 1.5), (1.5, 2.5), (3.0, 4.0)]
    );
}

#[test]
fn game_span_claims_the_whole_coverage_and_keeps_its_boundary() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/game.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    assert_eq!(units.len(), 1);
    let read = PitchCurveRead {
        values: vec![60.0; 200],
        frame_period_ms: 5.0,
        origin_sec: 0.0,
        basis: PitchBasis::TrackCurve,
    };
    let result = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &units,
        &[GameUnitOutcome::Game(vec![(0.2, 0.7)])],
        PitchMidiSegmentationMode::Auto,
        false,
    );
    assert_eq!(result.game_note_count, 1);
    assert_eq!(result.legacy_note_count, 0);
    assert_eq!(result.fallback_range_count, 0);
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(result.candidates[0].origin, CandidateOrigin::Game);
    assert_eq!(result.candidates[0].start_idx, 40);
    assert_eq!(result.candidates[0].end_idx, 140);
}

#[test]
fn game_candidates_keep_notes_shorter_than_the_legacy_threshold() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/short-game.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    let read = PitchCurveRead {
        values: vec![60.0; 200],
        frame_period_ms: 5.0,
        origin_sec: 0.0,
        basis: PitchBasis::TrackCurve,
    };
    let result = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &units,
        &[GameUnitOutcome::Game(vec![(0.01, 0.03)])],
        PitchMidiSegmentationMode::Auto,
        false,
    );
    assert_eq!(result.game_note_count, 1);
    assert_eq!(result.legacy_note_count, 0);
    assert_eq!(result.candidates[0].origin, CandidateOrigin::Game);
    assert!(result.candidates[0].end_idx - result.candidates[0].start_idx < 20);
}

#[test]
fn partial_coverage_uses_game_inside_and_classic_outside_without_overlap() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        0.5,
        Some("C:/missing/partial.wav"),
        0.5,
        0.0,
        0.5,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    let read = PitchCurveRead {
        values: vec![60.0; 200],
        frame_period_ms: 5.0,
        origin_sec: 0.0,
        basis: PitchBasis::TrackCurve,
    };
    let result = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &units,
        &[GameUnitOutcome::Game(vec![(0.1, 0.4)])],
        PitchMidiSegmentationMode::Auto,
        false,
    );
    assert_eq!(result.game_note_count, 1);
    assert_eq!(result.legacy_note_count, 1);
    assert_eq!(result.fallback_range_count, 1);
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(result.candidates[0].origin, CandidateOrigin::Game);
    assert_eq!(
        (result.candidates[0].start_idx, result.candidates[0].end_idx),
        (20, 80)
    );
    assert_eq!(result.candidates[1].origin, CandidateOrigin::Legacy);
    assert_eq!(
        (result.candidates[1].start_idx, result.candidates[1].end_idx),
        (100, 200)
    );
}

#[test]
fn game_failure_or_empty_falls_back_to_the_old_algorithm_for_the_whole_coverage() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/fallback.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    let read = PitchCurveRead {
        values: vec![60.0; 200],
        frame_period_ms: 5.0,
        origin_sec: 0.0,
        basis: PitchBasis::TrackCurve,
    };
    let result = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &units,
        &[GameUnitOutcome::Fallback],
        PitchMidiSegmentationMode::Auto,
        false,
    );
    assert_eq!(result.game_note_count, 0);
    assert_eq!(result.legacy_note_count, 1);
    assert_eq!(result.fallback_range_count, 1);
    assert_eq!(result.candidates[0].origin, CandidateOrigin::Legacy);
    assert_eq!(result.candidates[0].start_idx, 0);
    assert_eq!(result.candidates[0].end_idx, 200);

    let explicit_legacy = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &units,
        &[GameUnitOutcome::Game(vec![(0.1, 0.9)])],
        PitchMidiSegmentationMode::Legacy,
        false,
    );
    assert_eq!(explicit_legacy.game_note_count, 0);
    assert_eq!(explicit_legacy.legacy_note_count, 1);
    assert_eq!(explicit_legacy.fallback_range_count, 0);
}

#[test]
fn slide_bend_option_reaches_legacy_candidate_assembly() {
    let (timeline, root) = root_timeline();
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let mut values = vec![60.0f32; 20];
    values.extend((1..=200).map(|i| 60.0 + i as f32 * 0.04));
    values.extend(std::iter::repeat_n(68.0, 20));
    let read = PitchCurveRead {
        values,
        frame_period_ms: 5.0,
        origin_sec: 0.0,
        basis: PitchBasis::TrackCurve,
    };
    let split = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &[],
        &[],
        PitchMidiSegmentationMode::Legacy,
        false,
    );
    let merged = assemble_track_candidates(
        &timeline,
        &track_entry,
        &read,
        &[],
        &[],
        PitchMidiSegmentationMode::Legacy,
        true,
    );
    assert!(split.candidates.len() > merged.candidates.len());
    assert_eq!(merged.candidates.len(), 2);
    assert!(merged
        .candidates
        .iter()
        .all(|candidate| candidate.origin == CandidateOrigin::Legacy));
    assert_eq!(
        midi_export::pitch_bend_range_semitones(&merged.candidates).0,
        8
    );
}

fn resolve_ok_analyzer() -> impl FnMut(
    &Path,
    &Path,
    &[(f64, f64)],
    &dyn Fn() -> bool,
    &dyn Fn(usize, usize),
) -> Result<Vec<Vec<GameNoteEvent>>, String> {
    |_source, _dir, windows, _cancel, _progress| {
        Ok(windows
            .iter()
            .map(|&(start, end)| {
                vec![GameNoteEvent {
                    start_sec: start + 0.1,
                    end_sec: end - 0.1,
                    midi_note: 60.0,
                    voiced: true,
                }]
            })
            .collect())
    }
}

#[test]
fn resolve_groups_sources_reports_windows_and_returns_game_spans() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/a.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    add_audio_clip(
        &mut timeline,
        &root,
        2.0,
        1.0,
        Some("C:/missing/b.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 4.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    assert_eq!(units.len(), 2);
    let planned = planned_for(units);
    let calls = Cell::new(0usize);
    let progress_calls = Cell::new(0usize);
    let not_cancelled = || false;
    let progress = |_done: usize, _total: usize| progress_calls.set(progress_calls.get() + 1);
    let mut analyze = |_source: &Path,
                       _dir: &Path,
                       windows: &[(f64, f64)],
                       _cancel: &dyn Fn() -> bool,
                       _progress: &dyn Fn(usize, usize)|
     -> Result<Vec<Vec<GameNoteEvent>>, String> {
        calls.set(calls.get() + 1);
        resolve_ok_analyzer()(Path::new(""), Path::new(""), windows, _cancel, _progress)
    };
    let resolution = resolve_game_segments_with(
        &timeline,
        &planned,
        Some(Path::new("fake-model")),
        &not_cancelled,
        &progress,
        &mut analyze,
    )
    .expect("resolution");
    assert_eq!(calls.get(), 2);
    assert!(progress_calls.get() >= 2);
    assert_eq!(resolution.game_window_count, 2);
    assert!(resolution.warnings.is_empty());
    assert!(matches!(
        resolution.outcomes[0][0],
        GameUnitOutcome::Game(_)
    ));
    assert!(matches!(
        resolution.outcomes[0][1],
        GameUnitOutcome::Game(_)
    ));
}

#[test]
fn resolve_empty_and_error_fall_back_with_warnings_and_cancel_aborts() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/empty.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    let planned = planned_for(units);
    let not_cancelled = || false;
    let progress = |_: usize, _: usize| {};
    let mut empty = |_s: &Path,
                     _d: &Path,
                     windows: &[(f64, f64)],
                     _c: &dyn Fn() -> bool,
                     _p: &dyn Fn(usize, usize)| {
        Ok(vec![Vec::<GameNoteEvent>::new(); windows.len()])
    };
    let resolution = resolve_game_segments_with(
        &timeline,
        &planned,
        Some(Path::new("fake-model")),
        &not_cancelled,
        &progress,
        &mut empty,
    )
    .expect("empty resolution");
    assert!(resolution
        .warnings
        .iter()
        .any(|w| w.code == WARNING_GAME_EMPTY_SEGMENTATION));
    assert!(matches!(
        resolution.outcomes[0][0],
        GameUnitOutcome::Fallback
    ));

    let mut failed = |_s: &Path,
                      _d: &Path,
                      _w: &[(f64, f64)],
                      _c: &dyn Fn() -> bool,
                      _p: &dyn Fn(usize, usize)| { Err("boom".to_string()) };
    let resolution = resolve_game_segments_with(
        &timeline,
        &planned,
        Some(Path::new("fake-model")),
        &not_cancelled,
        &progress,
        &mut failed,
    )
    .expect("failed resolution");
    assert!(resolution
        .warnings
        .iter()
        .any(|w| w.code == WARNING_GAME_ANALYSIS_FAILED));
    assert!(matches!(
        resolution.outcomes[0][0],
        GameUnitOutcome::Fallback
    ));

    let cancelled = Cell::new(false);
    let cancel = || cancelled.get();
    let mut canceling = |_s: &Path,
                         _d: &Path,
                         _w: &[(f64, f64)],
                         _c: &dyn Fn() -> bool,
                         _p: &dyn Fn(usize, usize)| {
        cancelled.set(true);
        Err("cancelled".to_string())
    };
    assert_eq!(
        resolve_game_segments_with(
            &timeline,
            &planned,
            Some(Path::new("fake-model")),
            &cancel,
            &progress,
            &mut canceling,
        )
        .unwrap_err(),
        "cancelled"
    );
}

#[test]
fn cached_game_analysis_is_reused_but_vad_is_not() {
    let (mut timeline, root) = root_timeline();
    add_audio_clip(
        &mut timeline,
        &root,
        0.0,
        1.0,
        Some("C:/missing/cache.wav"),
        1.0,
        0.0,
        1.0,
        1.0,
        false,
        false,
    );
    let track_entry = entry(&root, "Lead", 0.0, 1.0, None);
    let units = plan_audio_units(&timeline, &track_entry, &PitchBasis::TrackCurve, 5.0);
    let unit = units[0].clone();
    let planned = planned_for(units);
    let analysis = TakeSyllableAnalysis {
        algorithm: GAME_ALGORITHM.to_string(),
        algorithm_version: GAME_ALGORITHM_VERSION,
        source_digest: unit.source_digest.clone(),
        source_spans_sec: vec![SyllableSpan {
            start_sec: 0.1,
            end_sec: 0.4,
            midi_note: Some(60.0),
            event_id: None,
        }],
        analyzed_window_sec: [unit.analysis_window.0, unit.analysis_window.1],
    };
    timeline.clips[0].takes[0].syllable_analysis = Some(analysis);
    let not_cancelled = || false;
    let progress = |_: usize, _: usize| {};
    let mut never_called = |_s: &Path,
                            _d: &Path,
                            _w: &[(f64, f64)],
                            _c: &dyn Fn() -> bool,
                            _p: &dyn Fn(usize, usize)|
     -> Result<Vec<Vec<GameNoteEvent>>, String> {
        panic!("cache hit must not run inference")
    };
    let resolution = resolve_game_segments_with(
        &timeline,
        &planned,
        None,
        &not_cancelled,
        &progress,
        &mut never_called,
    )
    .expect("cached resolution");
    assert!(resolution.warnings.is_empty());
    match &resolution.outcomes[0][0] {
        GameUnitOutcome::Game(spans) => assert_eq!(spans, &vec![(0.1, 0.4)]),
        GameUnitOutcome::Fallback => panic!("expected cached game spans"),
    }

    timeline.clips[0].takes[0]
        .syllable_analysis
        .as_mut()
        .unwrap()
        .algorithm = SYLLABLE_ALGORITHM.to_string();
    timeline.clips[0].takes[0]
        .syllable_analysis
        .as_mut()
        .unwrap()
        .algorithm_version = SYLLABLE_ALGORITHM_VERSION;
    let calls = Cell::new(0usize);
    let mut analyzer = |_s: &Path,
                        _d: &Path,
                        windows: &[(f64, f64)],
                        _c: &dyn Fn() -> bool,
                        _p: &dyn Fn(usize, usize)| {
        calls.set(calls.get() + 1);
        resolve_ok_analyzer()(Path::new(""), Path::new(""), windows, _c, _p)
    };
    let resolution = resolve_game_segments_with(
        &timeline,
        &planned,
        Some(Path::new("fake-model")),
        &not_cancelled,
        &progress,
        &mut analyzer,
    )
    .expect("vad must not satisfy the GAME cache");
    assert_eq!(calls.get(), 1);
    assert!(matches!(
        resolution.outcomes[0][0],
        GameUnitOutcome::Game(_)
    ));
}

#[test]
fn export_in_legacy_and_auto_without_audio_matches_and_does_not_mutate_timeline() {
    let (mut timeline, root) = root_timeline();
    let params = timeline
        .params_by_root_track
        .get_mut(&root)
        .expect("params");
    params.pitch_orig = vec![60.0; 200];
    params.pitch_edit = vec![0.0; 200];
    let before = serde_json::to_value(&timeline).unwrap();
    let dir = std::env::temp_dir().join(format!("hfs-pitch-midi-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let legacy_path = dir.join("legacy.mid");
    let auto_path = dir.join("auto.mid");
    let make_request =
        |path: &Path, mode: PitchMidiSegmentationMode| crate::midi_export::MidiExportRequest {
            output_path: path.to_string_lossy().to_string(),
            tracks: vec![entry(&root, "Lead", 0.0, 1.0, None)],
            bpm: 120.0,
            beats_per_bar: 4,
            base_scale: "C".to_string(),
            project_scale_notes: vec![],
            segmentation_mode: mode,
            export_slides_as_pitch_bend: false,
            move_export_region_to_start: false,
        };
    let legacy = crate::midi_export::export_pitch_to_midi(
        &timeline,
        make_request(&legacy_path, PitchMidiSegmentationMode::Legacy),
    );
    let auto = crate::midi_export::export_pitch_to_midi(
        &timeline,
        make_request(&auto_path, PitchMidiSegmentationMode::Auto),
    );
    assert_eq!(legacy["ok"], true, "{legacy}");
    assert_eq!(auto["ok"], true, "{auto}");
    assert_eq!(legacy["noteCount"], 1);
    assert_eq!(legacy["legacyNoteCount"], 1);
    assert_eq!(legacy["gameNoteCount"], 0);
    assert_eq!(legacy["fallbackRangeCount"], 0);
    assert_eq!(auto["legacyNoteCount"], 1);
    assert_eq!(auto["gameNoteCount"], 0);
    assert_eq!(auto["fallbackRangeCount"], 1);
    assert_eq!(
        std::fs::read(&legacy_path).unwrap(),
        std::fs::read(&auto_path).unwrap()
    );
    assert_eq!(serde_json::to_value(&timeline).unwrap(), before);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn export_request_option_turns_a_slide_into_pitch_bend() {
    let (mut timeline, root) = root_timeline();
    let mut values = vec![60.0f32; 20];
    values.extend((1..=200).map(|i| 60.0 + i as f32 * 0.04));
    values.extend(std::iter::repeat_n(68.0, 20));
    let params = timeline
        .params_by_root_track
        .get_mut(&root)
        .expect("params");
    params.pitch_orig = values;
    params.pitch_edit = vec![0.0; 240];

    let dir = std::env::temp_dir().join(format!("hfs-pitch-midi-slide-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make_request =
        |path: &Path, export_slides_as_pitch_bend: bool| crate::midi_export::MidiExportRequest {
            output_path: path.to_string_lossy().to_string(),
            tracks: vec![entry(&root, "Lead", 0.0, 1.2, None)],
            bpm: 120.0,
            beats_per_bar: 4,
            base_scale: "C".to_string(),
            project_scale_notes: vec![],
            segmentation_mode: PitchMidiSegmentationMode::Legacy,
            export_slides_as_pitch_bend,
            move_export_region_to_start: false,
        };
    let plain = crate::midi_export::export_pitch_to_midi(
        &timeline,
        make_request(&dir.join("plain.mid"), false),
    );
    let slide = crate::midi_export::export_pitch_to_midi(
        &timeline,
        make_request(&dir.join("slide.mid"), true),
    );
    assert_eq!(plain["ok"], true, "{plain}");
    assert_eq!(slide["ok"], true, "{slide}");
    let count_pitch_bend_events = |path: &Path| -> (usize, usize) {
        let bytes = std::fs::read(path).expect("read midi");
        let smf = midly::Smf::parse(&bytes).expect("parse midi");
        let mut pitch_bends = 0usize;
        let mut controllers = 0usize;
        for track in &smf.tracks {
            for event in track {
                if let midly::TrackEventKind::Midi { message, .. } = &event.kind {
                    match message {
                        midly::MidiMessage::PitchBend { .. } => pitch_bends += 1,
                        midly::MidiMessage::Controller { .. } => controllers += 1,
                        _ => {}
                    }
                }
            }
        }
        (pitch_bends, controllers)
    };
    assert_eq!(
        count_pitch_bend_events(&dir.join("plain.mid")),
        (0, 0),
        "disabled slide option must not write any pitch bend data"
    );
    let (slide_bends, slide_controllers) = count_pitch_bend_events(&dir.join("slide.mid"));
    assert!(
        slide_bends > 0,
        "enabled slide option must write pitch bends"
    );
    assert_eq!(slide_controllers, 4, "enabled option writes one RPN block");
    assert!(
        plain["noteCount"].as_u64().unwrap() > slide["noteCount"].as_u64().unwrap(),
        "slide option must reduce the note count: plain={plain} slide={slide}"
    );
    assert_eq!(slide["legacyNoteCount"], slide["noteCount"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn wide_game_candidates_raise_the_rpn_range_and_report_clamping() {
    let wide = midi_export::candidate_for_range(
        &[60.0, 61.0, 62.0, 63.0, 64.0, 65.0, 66.0],
        0,
        7,
        CandidateOrigin::Game,
    )
    .expect("wide candidate");
    let (semitones, clamped) = midi_export::pitch_bend_range_semitones(&[wide.clone()]);
    assert_eq!(semitones, 4);
    assert!(!clamped);
    let converter = midi_export::TempoTickConverter::new(&TimelineState::default(), 120.0);
    let events = midi_export::emit_note_events(&[wide], 5.0, 0.0, 0, &converter, true);
    let cc6 = events
        .iter()
        .find_map(|event| match &event.kind {
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::Controller { controller, value },
                ..
            } if controller.as_int() == 6 => Some(value.as_int()),
            _ => None,
        })
        .expect("RPN CC6");
    assert_eq!(cc6, 4);

    let extreme = midi_export::candidate_for_range(
        &[60.0, 70.0, 80.0, 90.0, 100.0, 110.0, 120.0],
        0,
        7,
        CandidateOrigin::Game,
    )
    .expect("extreme candidate");
    assert_eq!(
        midi_export::pitch_bend_range_semitones(&[extreme]),
        (24, true)
    );
}

#[test]
fn preview_request_accepts_tracks_and_serializes_camel_case() {
    let request: PitchMidiExportPreviewRequest = serde_json::from_value(json!({
        "tracks": [{
            "trackId": "t1", "rootTrackId": "t1", "name": "Lead",
            "startSec": 0.0, "endSec": 1.0
        }]
    }))
    .unwrap();
    assert_eq!(request.tracks.len(), 1);
    let progress = PitchMidiExportProgress {
        active: true,
        stage: "game".into(),
        completed_windows: 1,
        total_windows: 2,
        message: None,
    };
    let value = serde_json::to_value(progress).unwrap();
    assert_eq!(value["completedWindows"], 1);
    assert_eq!(value["totalWindows"], 2);
}
