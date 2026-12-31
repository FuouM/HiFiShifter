//! Pitch curve to MIDI: audio coverage planning, GAME note boundaries, candidate assembly.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_midi_export.md

use crate::game_onnx::{
    self, full_source_voiced_spans, GameInferenceConfig, GameNoteEvent, GAME_ALGORITHM,
    GAME_ALGORITHM_VERSION, GAME_WINDOW_PAD_SEC,
};
use crate::midi_export::{
    self, CandidateOrigin, MidiExportTrackEntry, NoteCandidate, PitchMidiSegmentationMode,
};
use crate::note_blocks::projected_note_spans_from_source_spans;
use crate::param_blocks::projection::{project_span, ClipProjection};
use crate::param_blocks::source_digest;
use crate::param_blocks::types::{BlockLabel, TakeSpan};
use crate::state::{clip_source_media_duration_sec, Clip, ClipTake, TimelineState};
use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub const WARNING_GAME_MODEL_UNAVAILABLE: &str = "GAME_MODEL_UNAVAILABLE";
pub const WARNING_GAME_ANALYSIS_FAILED: &str = "GAME_ANALYSIS_FAILED";
pub const WARNING_GAME_EMPTY_SEGMENTATION: &str = "GAME_EMPTY_SEGMENTATION";
pub const WARNING_GAME_SKIPPED_PITCH_SOURCE: &str = "GAME_SKIPPED_PITCH_SOURCE";
pub const WARNING_GAME_PITCH_RANGE_CLAMPED: &str = "GAME_PITCH_RANGE_CLAMPED";

const STAGE_PLANNING: &str = "planning";
const STAGE_READING: &str = "reading";
const STAGE_GAME: &str = "game";
const STAGE_ENCODING: &str = "encoding";

/// A non-fatal warning: the export goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PitchMidiExportWarning {
    pub code: String,
    pub message: String,
}

/// The preview needs only the tracks: it reads no file and runs no FCPE or GAME.
#[derive(Debug, Clone, Deserialize)]
pub struct PitchMidiExportPreviewRequest {
    pub tracks: Vec<MidiExportTrackEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PitchMidiExportPreviewTrack {
    pub name: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub audio_covered_sec: f64,
    pub audio_uncovered_sec: f64,
    pub game_window_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PitchMidiExportPreview {
    pub ok: bool,
    pub game_available: bool,
    pub game_unavailable_reason: Option<String>,
    pub total_sec: f64,
    pub audio_covered_sec: f64,
    pub audio_uncovered_sec: f64,
    pub game_window_count: usize,
    pub game_unit_count: usize,
    pub legacy_unit_count: usize,
    pub tracks: Vec<PitchMidiExportPreviewTrack>,
}

/// Process-wide export progress, separate from `syllable_analysis_progress` (the block layer
/// shows that one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PitchMidiExportProgress {
    pub active: bool,
    pub stage: String,
    pub completed_windows: u32,
    pub total_windows: u32,
    pub message: Option<String>,
}

static PITCH_MIDI_EXPORT_PROGRESS: OnceLock<Mutex<Option<PitchMidiExportProgress>>> =
    OnceLock::new();
static PITCH_MIDI_EXPORT_ACTIVE: AtomicBool = AtomicBool::new(false);
static PITCH_MIDI_EXPORT_CANCELLED: AtomicBool = AtomicBool::new(false);

fn progress_slot() -> &'static Mutex<Option<PitchMidiExportProgress>> {
    PITCH_MIDI_EXPORT_PROGRESS.get_or_init(|| Mutex::new(None))
}

/// The current progress; the inactive default when nothing runs.
pub fn get_pitch_midi_export_progress() -> PitchMidiExportProgress {
    progress_slot()
        .lock_or_recover()
        .clone()
        .unwrap_or_default()
}

/// Cancels the running export. Ignored when none runs, so it cannot stick to the next one.
pub fn cancel_pitch_midi_export() {
    if PITCH_MIDI_EXPORT_ACTIVE.load(Ordering::Acquire) {
        PITCH_MIDI_EXPORT_CANCELLED.store(true, Ordering::Release);
    }
}

pub(crate) fn pitch_midi_export_cancelled() -> bool {
    PITCH_MIDI_EXPORT_CANCELLED.load(Ordering::Acquire)
}

pub(crate) fn set_pitch_midi_export_progress(
    stage: &str,
    completed_windows: usize,
    total_windows: usize,
    message: Option<String>,
) {
    let mut slot = progress_slot().lock_or_recover();
    *slot = Some(PitchMidiExportProgress {
        active: true,
        stage: stage.to_string(),
        completed_windows: completed_windows.min(u32::MAX as usize) as u32,
        total_windows: total_windows.min(u32::MAX as usize) as u32,
        message,
    });
}

pub(crate) fn set_pitch_midi_export_encoding_stage() {
    set_pitch_midi_export_progress(STAGE_ENCODING, 0, 0, None);
}

/// Single-flight guard: one export per process, since the cancel flag is shared.
pub(crate) struct PitchMidiExportRun {
    _private: (),
}

impl Drop for PitchMidiExportRun {
    fn drop(&mut self) {
        PITCH_MIDI_EXPORT_ACTIVE.store(false, Ordering::Release);
        PITCH_MIDI_EXPORT_CANCELLED.store(false, Ordering::Release);
        *progress_slot().lock_or_recover() = None;
    }
}

pub(crate) fn begin_pitch_midi_export() -> Result<PitchMidiExportRun, String> {
    if PITCH_MIDI_EXPORT_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("pitch_midi_export_busy".into());
    }
    PITCH_MIDI_EXPORT_CANCELLED.store(false, Ordering::Release);
    *progress_slot().lock_or_recover() = Some(PitchMidiExportProgress {
        active: true,
        stage: STAGE_PLANNING.to_string(),
        completed_windows: 0,
        total_windows: 0,
        message: None,
    });
    Ok(PitchMidiExportRun { _private: () })
}

/// Where a pitch curve was read from. `ClipMidiNotes` never uses GAME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PitchBasis {
    TrackCurve,
    ClipAudio { clip_id: String },
    ClipMidiNotes { clip_id: String },
}

/// The curve and the project time of its first frame.
#[derive(Debug, Clone)]
pub(crate) struct PitchCurveRead {
    pub values: Vec<f32>,
    pub frame_period_ms: f64,
    pub origin_sec: f64,
    pub basis: PitchBasis,
}

/// An analysable audio unit: what a clip's active take covers audibly in the project.
#[derive(Debug, Clone)]
pub(crate) struct AudioUnit {
    pub clip_id: String,
    pub take_id: String,
    pub source_path: String,
    pub source_digest: String,
    pub analysis_window: (f64, f64),
    pub coverage: Vec<(f64, f64)>,
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedTrack {
    pub read: PitchCurveRead,
    pub units: Vec<AudioUnit>,
}

#[derive(Debug, Clone)]
pub(crate) enum GameUnitOutcome {
    Game(Vec<(f64, f64)>),
    Fallback,
}

#[derive(Debug, Clone)]
pub(crate) struct GameResolution {
    pub outcomes: Vec<Vec<GameUnitOutcome>>,
    pub warnings: Vec<PitchMidiExportWarning>,
    pub game_window_count: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct PitchMidiTrackCandidates {
    pub has_pitch: bool,
    pub frame_period_ms: f64,
    pub origin_sec: f64,
    pub candidates: Vec<NoteCandidate>,
    pub game_note_count: usize,
    pub legacy_note_count: usize,
    pub fallback_range_count: usize,
    pub bend_range_clamped: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PitchMidiExportCandidates {
    pub tracks: Vec<Option<PitchMidiTrackCandidates>>,
    pub warnings: Vec<PitchMidiExportWarning>,
    pub game_note_count: usize,
    pub legacy_note_count: usize,
    pub fallback_range_count: usize,
    pub game_window_count: usize,
}

fn valid_interval(start: f64, end: f64) -> bool {
    start.is_finite() && end.is_finite() && end > start + 1e-9
}

fn union_ranges(mut ranges: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    ranges.retain(|&(start, end)| valid_interval(start, end));
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = out.last_mut() {
            if start <= last.1 + 1e-9 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        out.push((start, end));
    }
    out
}

/// Drops duplicate GAME intervals and trims the head of overlapping ones; touching intervals
/// keep their separate boundaries.
fn trim_overlapping_intervals(mut intervals: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    intervals.retain(|&(start, end)| valid_interval(start, end));
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut kept: Vec<(f64, f64)> = Vec::new();
    for (start, end) in intervals {
        let mut start = start;
        if let Some(last) = kept.last() {
            if (start - last.0).abs() <= 1e-9 && (end - last.1).abs() <= 1e-9 {
                continue;
            }
            if start < last.1 - 1e-9 {
                start = last.1;
            }
        }
        if end > start + 1e-9 {
            kept.push((start, end));
        }
    }
    kept
}

fn intersect_with_ranges(start: f64, end: f64, ranges: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(range_start, range_end) in ranges {
        let clipped_start = start.max(range_start);
        let clipped_end = end.min(range_end);
        if valid_interval(clipped_start, clipped_end) {
            out.push((clipped_start, clipped_end));
        }
    }
    out
}

fn push_warning(warnings: &mut Vec<PitchMidiExportWarning>, code: &str, message: String) {
    if warnings.iter().any(|warning| warning.code == code) {
        return;
    }
    warnings.push(PitchMidiExportWarning {
        code: code.to_string(),
        message,
    });
}

fn game_model_availability() -> Result<PathBuf, String> {
    if !cfg!(feature = "onnx") {
        return Err("GAME inference is unavailable: the onnx feature is disabled".into());
    }
    game_onnx::resolve_model_dir().ok_or_else(|| "GAME model directory was not found".into())
}

fn active_source_path<'a>(clip: &'a Clip, take: &'a ClipTake) -> Option<&'a str> {
    take.source_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .or_else(|| {
            clip.source_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
        })
}

fn preview_pitch_basis(timeline: &TimelineState, entry: &MidiExportTrackEntry) -> PitchBasis {
    if !midi_export::prefers_clip_pitch_source(timeline, entry) {
        return PitchBasis::TrackCurve;
    }
    let Some(clip_id) = entry.clip_id.as_deref() else {
        return PitchBasis::TrackCurve;
    };
    let Some(clip) = timeline.clips.iter().find(|clip| clip.id == clip_id) else {
        return PitchBasis::TrackCurve;
    };
    if clip.pitch_source_notes().is_some() {
        return PitchBasis::ClipMidiNotes {
            clip_id: clip.id.clone(),
        };
    }
    if clip.takes.is_empty() {
        return PitchBasis::TrackCurve;
    }
    let take = clip.active_take();
    if active_source_path(clip, take).is_some() {
        PitchBasis::ClipAudio {
            clip_id: clip.id.clone(),
        }
    } else {
        PitchBasis::TrackCurve
    }
}

/// Planning only: the audio units behind an entry's curve and the project ranges they cover.
/// Reads no audio, runs no FCPE or GAME.
pub(crate) fn plan_audio_units(
    timeline: &TimelineState,
    entry: &MidiExportTrackEntry,
    basis: &PitchBasis,
    frame_period_ms: f64,
) -> Vec<AudioUnit> {
    let fp = frame_period_ms.max(0.1);
    if !entry.start_sec.is_finite()
        || !entry.end_sec.is_finite()
        || entry.end_sec <= entry.start_sec + 1e-9
    {
        return Vec::new();
    }
    let digest_fp = timeline.frame_period_ms().max(0.1);
    let clips: Vec<&Clip> = match basis {
        PitchBasis::ClipMidiNotes { .. } => return Vec::new(),
        PitchBasis::ClipAudio { clip_id } => timeline
            .clips
            .iter()
            .filter(|clip| clip.id == *clip_id)
            .collect(),
        PitchBasis::TrackCurve => timeline
            .clips
            .iter()
            .filter(|clip| {
                timeline.resolve_root_track_id(&clip.track_id).as_deref()
                    == Some(entry.root_track_id.as_str())
            })
            .collect(),
    };

    let mut units = Vec::new();
    for clip in clips {
        if clip.takes.is_empty() || clip.pitch_source_notes().is_some() {
            continue;
        }
        let take = clip.active_take();
        let Some(source_path) = active_source_path(clip, take) else {
            continue;
        };
        let projection = ClipProjection::from_clip_take(clip, take);
        let audible = projection.audible_source_window();
        let media = clip_source_media_duration_sec(clip).unwrap_or(f64::INFINITY);
        let window = (audible.0.max(0.0), audible.1.min(media));
        if !valid_interval(window.0, window.1) {
            continue;
        }
        let span = TakeSpan {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            cycle: 0,
            source_start_sec: window.0,
            source_end_sec: window.1,
            syllable_id: None,
            label: BlockLabel::Syllable,
        };
        let mut coverage = Vec::new();
        for interval in project_span(&projection, &span, fp) {
            let start = interval.start_frame as f64 * fp / 1000.0;
            let end = interval.end_frame_exclusive as f64 * fp / 1000.0;
            let start = start.max(entry.start_sec);
            let end = end.min(entry.end_sec);
            if valid_interval(start, end) {
                coverage.push((start, end));
            }
        }
        let coverage = union_ranges(coverage);
        if coverage.is_empty() {
            continue;
        }
        units.push(AudioUnit {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            source_path: source_path.to_string(),
            source_digest: source_digest(clip, digest_fp),
            analysis_window: (audible.0.min(audible.1), audible.0.max(audible.1)),
            coverage,
        });
    }
    units
}

/// Read-only preview: the export's planning without reading curves or running FCPE or GAME.
pub fn preview_pitch_midi_export(
    timeline: &TimelineState,
    tracks: &[MidiExportTrackEntry],
) -> PitchMidiExportPreview {
    let model = game_model_availability();
    let game_available = model.is_ok();
    let game_unavailable_reason = model.err();
    let fp = timeline.frame_period_ms().max(0.1);
    let mut preview = PitchMidiExportPreview {
        ok: true,
        game_available,
        game_unavailable_reason,
        total_sec: 0.0,
        audio_covered_sec: 0.0,
        audio_uncovered_sec: 0.0,
        game_window_count: 0,
        game_unit_count: 0,
        legacy_unit_count: 0,
        tracks: Vec::with_capacity(tracks.len()),
    };
    for entry in tracks {
        let total_sec = (entry.end_sec - entry.start_sec).max(0.0);
        let basis = preview_pitch_basis(timeline, entry);
        let units = plan_audio_units(timeline, entry, &basis, fp);
        let windows: Vec<(f64, f64)> = units.iter().map(|unit| unit.analysis_window).collect();
        let window_count = game_onnx::merged_window_count(&windows, GAME_WINDOW_PAD_SEC);
        let coverage = union_ranges(
            units
                .iter()
                .flat_map(|unit| unit.coverage.iter().copied())
                .collect(),
        );
        let covered_sec: f64 = coverage.iter().map(|(start, end)| end - start).sum();
        let covered_sec = covered_sec.min(total_sec).max(0.0);
        let uncovered_sec = (total_sec - covered_sec).max(0.0);
        if covered_sec <= 1e-9 {
            preview.legacy_unit_count += 1;
        }
        preview.game_unit_count += units.len();
        preview.game_window_count += window_count;
        preview.total_sec += total_sec;
        preview.audio_covered_sec += covered_sec;
        preview.audio_uncovered_sec += uncovered_sec;
        preview.tracks.push(PitchMidiExportPreviewTrack {
            name: entry.name.clone(),
            start_sec: entry.start_sec,
            end_sec: entry.end_sec,
            audio_covered_sec: covered_sec,
            audio_uncovered_sec: uncovered_sec,
            game_window_count: window_count,
        });
    }
    preview
}

fn cached_game_spans(timeline: &TimelineState, unit: &AudioUnit) -> Option<Vec<(f64, f64)>> {
    let clip = timeline.clips.iter().find(|clip| clip.id == unit.clip_id)?;
    let take = clip.take(&unit.take_id)?;
    let analysis = take.syllable_analysis.as_ref()?;
    // `is_current_for_window` also accepts VAD results, so check that this one is from GAME.
    if analysis.algorithm != GAME_ALGORITHM
        || analysis.algorithm_version != GAME_ALGORITHM_VERSION
        || !analysis.is_current_for_window(&unit.source_digest, unit.analysis_window)
    {
        return None;
    }
    let spans: Vec<(f64, f64)> = analysis
        .source_spans_sec
        .iter()
        .filter(|span| valid_interval(span.start_sec, span.end_sec))
        .map(|span| (span.start_sec, span.end_sec))
        .collect();
    if spans.is_empty() {
        None
    } else {
        Some(spans)
    }
}

fn group_windows(planned: &[Option<PlannedTrack>], members: &[(usize, usize)]) -> Vec<(f64, f64)> {
    members
        .iter()
        .map(|&(track_index, unit_index)| {
            planned[track_index].as_ref().unwrap().units[unit_index].analysis_window
        })
        .collect()
}

fn resolve_game_segments(
    timeline: &TimelineState,
    planned: &[Option<PlannedTrack>],
    external_cancel: &dyn Fn() -> bool,
) -> Result<GameResolution, String> {
    let model = game_model_availability();
    let model_dir = model.as_ref().ok().map(PathBuf::as_path);
    let cancel = || pitch_midi_export_cancelled() || external_cancel();
    let progress = |done: usize, total: usize| {
        set_pitch_midi_export_progress(STAGE_GAME, done, total, None);
    };
    let mut analyze = |source: &Path,
                       dir: &Path,
                       windows: &[(f64, f64)],
                       cancel_flag: &dyn Fn() -> bool,
                       progress_cb: &dyn Fn(usize, usize)|
     -> Result<Vec<Vec<GameNoteEvent>>, String> {
        game_onnx::analyze_source_windows(
            source,
            dir,
            windows,
            GAME_WINDOW_PAD_SEC,
            GameInferenceConfig::default(),
            cancel_flag,
            progress_cb,
        )
    };
    resolve_game_segments_with(
        timeline,
        planned,
        model_dir,
        &cancel,
        &progress,
        &mut analyze,
    )
}

fn resolve_game_segments_with(
    timeline: &TimelineState,
    planned: &[Option<PlannedTrack>],
    model_dir: Option<&Path>,
    cancel: &dyn Fn() -> bool,
    progress: &dyn Fn(usize, usize),
    analyze: &mut dyn FnMut(
        &Path,
        &Path,
        &[(f64, f64)],
        &dyn Fn() -> bool,
        &dyn Fn(usize, usize),
    ) -> Result<Vec<Vec<GameNoteEvent>>, String>,
) -> Result<GameResolution, String> {
    let mut outcomes: Vec<Vec<GameUnitOutcome>> = planned
        .iter()
        .map(|track| {
            track
                .as_ref()
                .map(|track| vec![GameUnitOutcome::Fallback; track.units.len()])
                .unwrap_or_default()
        })
        .collect();
    let mut warnings: Vec<PitchMidiExportWarning> = Vec::new();
    let mut groups: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();

    for (track_index, track) in planned.iter().enumerate() {
        let Some(track) = track else { continue };
        for (unit_index, unit) in track.units.iter().enumerate() {
            if let Some(spans) = cached_game_spans(timeline, unit) {
                outcomes[track_index][unit_index] = GameUnitOutcome::Game(spans);
            } else {
                groups
                    .entry(unit.source_path.clone())
                    .or_default()
                    .push((track_index, unit_index));
            }
        }
    }

    if groups.is_empty() {
        return Ok(GameResolution {
            outcomes,
            warnings,
            game_window_count: 0,
        });
    }
    let Some(model_dir) = model_dir else {
        push_warning(
            &mut warnings,
            WARNING_GAME_MODEL_UNAVAILABLE,
            "GAME model directory was not found; classic curve segmentation is used".into(),
        );
        return Ok(GameResolution {
            outcomes,
            warnings,
            game_window_count: 0,
        });
    };

    let group_window_counts: Vec<usize> = groups
        .values()
        .map(|members| {
            let windows = group_windows(planned, members);
            game_onnx::merged_window_count(&windows, GAME_WINDOW_PAD_SEC)
        })
        .collect();
    let total_windows: usize = group_window_counts.iter().sum();
    progress(0, total_windows);
    let completed = Cell::new(0usize);

    for (group_index, (source_path, members)) in groups.iter().enumerate() {
        if cancel() {
            return Err("cancelled".into());
        }
        let windows = group_windows(planned, members);
        let group_window_count = group_window_counts[group_index];
        let completed_before = completed.get();
        let progress_cb = |done: usize, _total: usize| {
            progress(
                completed_before + done.min(group_window_count),
                total_windows,
            );
        };
        let result = analyze(
            Path::new(source_path),
            model_dir,
            &windows,
            cancel,
            &progress_cb,
        );
        match result {
            Ok(per_window) => {
                for (offset, &(track_index, unit_index)) in members.iter().enumerate() {
                    let spans = full_source_voiced_spans(
                        per_window.get(offset).map(Vec::as_slice).unwrap_or(&[]),
                    )
                    .into_iter()
                    .filter(|(start, end, _note)| valid_interval(*start, *end))
                    .map(|(start, end, _note)| (start, end))
                    .collect::<Vec<_>>();
                    if spans.is_empty() {
                        push_warning(
                            &mut warnings,
                            WARNING_GAME_EMPTY_SEGMENTATION,
                            "GAME returned no voiced notes for an audio span; classic curve segmentation is used for that span".into(),
                        );
                    } else {
                        outcomes[track_index][unit_index] = GameUnitOutcome::Game(spans);
                    }
                }
            }
            Err(error) => {
                if cancel() {
                    return Err("cancelled".into());
                }
                push_warning(
                    &mut warnings,
                    WARNING_GAME_ANALYSIS_FAILED,
                    format!("GAME analysis failed; classic curve segmentation is used: {error}"),
                );
            }
        }
        completed.set(completed.get().saturating_add(group_window_count));
        progress(completed.get(), total_windows);
    }

    Ok(GameResolution {
        outcomes,
        warnings,
        game_window_count: total_windows,
    })
}

fn mark_claimed(
    claimed: &mut [bool],
    origin_sec: f64,
    frame_period_ms: f64,
    coverage: &[(f64, f64)],
) {
    let step = frame_period_ms.max(1e-6) / 1000.0;
    let mut range_index = 0usize;
    for (index, is_claimed) in claimed.iter_mut().enumerate() {
        let time = origin_sec + index as f64 * step;
        while range_index < coverage.len() && time >= coverage[range_index].1 - 1e-9 {
            range_index += 1;
        }
        if range_index < coverage.len()
            && time >= coverage[range_index].0 - 1e-9
            && time < coverage[range_index].1 - 1e-9
        {
            *is_claimed = true;
        }
    }
}

fn index_ranges_from_intervals(
    intervals: &[(f64, f64)],
    origin_sec: f64,
    frame_period_ms: f64,
    value_count: usize,
) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let max_index = value_count as f64;
    for &(start, end) in intervals {
        let start_index = (((start - origin_sec) * 1000.0 / frame_period_ms).round())
            .clamp(0.0, max_index) as usize;
        let end_index = (((end - origin_sec) * 1000.0 / frame_period_ms).round())
            .clamp(0.0, max_index) as usize;
        if end_index > start_index {
            ranges.push((start_index, end_index));
        }
    }
    ranges.sort_by_key(|&(start, end)| (start, end));
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        let mut start = start;
        if let Some(last) = kept.last() {
            if start < last.1 {
                start = last.1;
            }
        }
        if end > start {
            kept.push((start, end));
        }
    }
    kept
}

fn assemble_track_candidates(
    timeline: &TimelineState,
    entry: &MidiExportTrackEntry,
    read: &PitchCurveRead,
    units: &[AudioUnit],
    outcomes: &[GameUnitOutcome],
    mode: PitchMidiSegmentationMode,
    export_slides_as_pitch_bend: bool,
) -> PitchMidiTrackCandidates {
    let fp = read.frame_period_ms.max(1e-6);
    let values = &read.values;
    let value_count = values.len();
    let has_pitch = values.iter().any(|value| *value > 0.0);
    let mut claimed = vec![false; value_count];
    let mut game_intervals: Vec<(f64, f64)> = Vec::new();

    if mode == PitchMidiSegmentationMode::Auto {
        for (unit_index, unit) in units.iter().enumerate() {
            let Some(GameUnitOutcome::Game(spans)) = outcomes.get(unit_index) else {
                continue;
            };
            let Some(clip) = timeline.clips.iter().find(|clip| clip.id == unit.clip_id) else {
                continue;
            };
            let Some(take) = clip.take(&unit.take_id) else {
                continue;
            };
            mark_claimed(&mut claimed, read.origin_sec, fp, &unit.coverage);
            let projected = projected_note_spans_from_source_spans(clip, take, spans, fp);
            for (start, end) in projected {
                for (clipped_start, clipped_end) in
                    intersect_with_ranges(start, end, &unit.coverage)
                {
                    let clipped_start = clipped_start.max(entry.start_sec);
                    let clipped_end = clipped_end.min(entry.end_sec);
                    if valid_interval(clipped_start, clipped_end) {
                        game_intervals.push((clipped_start, clipped_end));
                    }
                }
            }
        }
    }

    let game_intervals = trim_overlapping_intervals(game_intervals);
    let index_ranges =
        index_ranges_from_intervals(&game_intervals, read.origin_sec, fp, value_count);
    let mut candidates: Vec<NoteCandidate> = Vec::new();
    for (start_index, end_index) in index_ranges {
        if let Some(candidate) =
            midi_export::candidate_for_range(values, start_index, end_index, CandidateOrigin::Game)
        {
            candidates.push(candidate);
        }
    }

    let mut fallback_range_count = 0usize;
    let mut cursor = 0usize;
    while cursor < value_count {
        if claimed[cursor] {
            cursor += 1;
            continue;
        }
        let run_start = cursor;
        while cursor < value_count && !claimed[cursor] {
            cursor += 1;
        }
        let run = &values[run_start..cursor];
        if mode == PitchMidiSegmentationMode::Auto
            && run.iter().any(|value| value.is_finite() && *value > 0.0)
        {
            fallback_range_count += 1;
        }
        let legacy = midi_export::collect_legacy_candidates_with_options(
            run,
            fp,
            run_start,
            export_slides_as_pitch_bend,
        );
        candidates.extend(legacy);
    }

    candidates.sort_by(|a, b| {
        a.start_idx
            .cmp(&b.start_idx)
            .then(a.end_idx.cmp(&b.end_idx))
    });
    let game_note_count = candidates
        .iter()
        .filter(|candidate| candidate.origin == CandidateOrigin::Game)
        .count();
    let legacy_note_count = candidates
        .iter()
        .filter(|candidate| candidate.origin == CandidateOrigin::Legacy)
        .count();
    let (_, clamped) = midi_export::pitch_bend_range_semitones(&candidates);
    // Without slides as pitch bend no bend is written, so there is no range to warn about.
    let bend_range_clamped = export_slides_as_pitch_bend && clamped;

    PitchMidiTrackCandidates {
        has_pitch,
        frame_period_ms: fp,
        origin_sec: read.origin_sec,
        candidates,
        game_note_count,
        legacy_note_count,
        fallback_range_count,
        bend_range_clamped,
    }
}

/// Reads the curves, plans, binds GAME boundaries and assembles the candidates; the caller only
/// encodes and writes. `external_cancel` is the host's own cancel probe (an MCP request); the
/// app's dialog passes one that is always false and uses the process-wide flag.
pub(crate) fn compute_pitch_midi_candidates_with_cancel(
    timeline: &TimelineState,
    entries: &[MidiExportTrackEntry],
    mode: PitchMidiSegmentationMode,
    export_slides_as_pitch_bend: bool,
    external_cancel: &dyn Fn() -> bool,
) -> Result<PitchMidiExportCandidates, String> {
    let cancelled = || pitch_midi_export_cancelled() || external_cancel();
    let mut planned: Vec<Option<PlannedTrack>> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if cancelled() {
            return Err("cancelled".into());
        }
        set_pitch_midi_export_progress(STAGE_READING, index, entries.len(), None);
        match midi_export::read_pitch_for_export_with_basis(timeline, entry) {
            Ok(read) => {
                let units = if mode == PitchMidiSegmentationMode::Auto {
                    plan_audio_units(timeline, entry, &read.basis, read.frame_period_ms)
                } else {
                    Vec::new()
                };
                planned.push(Some(PlannedTrack { read, units }));
            }
            Err(_) => planned.push(None),
        }
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    let resolution = if mode == PitchMidiSegmentationMode::Auto {
        Some(resolve_game_segments(timeline, &planned, external_cancel)?)
    } else {
        None
    };
    let mut warnings: Vec<PitchMidiExportWarning> = resolution
        .as_ref()
        .map(|resolution| resolution.warnings.clone())
        .unwrap_or_default();
    let game_window_count = resolution
        .as_ref()
        .map(|resolution| resolution.game_window_count)
        .unwrap_or(0);
    let mut tracks = Vec::with_capacity(entries.len());
    let mut game_note_count = 0usize;
    let mut legacy_note_count = 0usize;
    let mut fallback_range_count = 0usize;

    for (index, entry) in entries.iter().enumerate() {
        let Some(plan) = planned.get(index).and_then(Option::as_ref) else {
            tracks.push(None);
            continue;
        };
        if mode == PitchMidiSegmentationMode::Auto
            && matches!(&plan.read.basis, PitchBasis::ClipMidiNotes { .. })
        {
            push_warning(
                &mut warnings,
                WARNING_GAME_SKIPPED_PITCH_SOURCE,
                format!(
                    "{} uses MIDI pitch notes, not audio; classic segmentation is used",
                    entry.name
                ),
            );
        }
        let outcomes = resolution
            .as_ref()
            .and_then(|resolution| resolution.outcomes.get(index))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let result = assemble_track_candidates(
            timeline,
            entry,
            &plan.read,
            &plan.units,
            outcomes,
            mode,
            export_slides_as_pitch_bend,
        );
        if result.bend_range_clamped {
            push_warning(
                &mut warnings,
                WARNING_GAME_PITCH_RANGE_CLAMPED,
                format!(
                    "{} exceeds the 24-semitone pitch bend range; the bend range was clamped",
                    entry.name
                ),
            );
        }
        game_note_count += result.game_note_count;
        legacy_note_count += result.legacy_note_count;
        fallback_range_count += result.fallback_range_count;
        tracks.push(Some(result));
    }

    Ok(PitchMidiExportCandidates {
        tracks,
        warnings,
        game_note_count,
        legacy_note_count,
        fallback_range_count,
        game_window_count,
    })
}

#[cfg(test)]
mod tests;
