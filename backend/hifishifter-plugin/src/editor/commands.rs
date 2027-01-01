//! Plugin admission and type adaptation for the original GUI commands; uses the shared
//! param / history / waveform implementations and accepts no host geometry changes.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/commands.md
use super::session::EditorSession;
use base64::Engine as _;
use hifishifter_kernel::editor::{history, params, pitch_reference, waveform, ParamHost};
use hifishifter_kernel::state::*;
use hifishifter_plugin_core::sync::{self, MutexExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

mod pitch_midi_export;
pub(crate) use pitch_midi_export::pitch_midi_export_request_from_args;
use pitch_midi_export::preview_pitch_midi_export_request_from_args;

pub(super) fn mutates_audio(command: &str) -> bool {
    matches!(
        command,
        "set_param_frames"
            | "restore_param_frames"
            | "set_static_param"
            | "convert_mix_param"
            // Stretch mapping rewrites param curves too: in-flight renders must be invalidated.
            | "stretch_track_linked_params"
            // MIDI import rewrites whole pitch curves, like `set_param_frames`.
            | "import_midi_to_pitch"
            // External clipboard paste rewrites curves: invalidate in-flight renders.
            | "paste_vocalshifter_clipboard"
            // REAPER pitch conversion rewrites curves in both directions: invalidate renders.
            | "import_host_take_pitch"
            | "export_host_take_pitch"
            | "set_track_state"
            | "move_track"
            | "history_step"
            | "history_seek"
            | "plugin_mcp_edit"
            | "plugin_mcp_history"
            | "plugin_mcp_undo_last_agent_step"
    )
}

/// Whether the command only changes plugin-owned state (param curves / param block layout)
/// and never host project state, so it needs a host undo anchor (see the design notes).
pub(crate) fn anchors_host_undo(command: &str) -> bool {
    matches!(
        command,
        "set_param_frames"
            | "restore_param_frames"
            | "set_static_param"
            | "convert_mix_param"
            | "stretch_track_linked_params"
            | "import_midi_to_pitch"
            | "paste_vocalshifter_clipboard"
            | "import_host_take_pitch"
            | "set_param_block_edits"
            // Track view / private grouping also write plugin authority only.
            | "set_track_state"
            | "move_track"
    )
}

/// The lane a command runs on: host UI thread (HWND / COM / host callbacks), actor queue
/// (`&EditorSession`), or the slow lane for tens-of-seconds work ([`super::slow_lane`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Actor,
    Slow,
}

/// Slow-lane command table, the only dispatch source; a new entry needs a same-named arm in
/// [`dispatch_slow`] (`every_slow_command_is_dispatchable` catches omissions).
const SLOW_COMMANDS: &[&str] = &[
    "run_vocoder_benchmark",
    "analyze_clip_syllables",
    "export_pitch_to_midi",
];

/// Limit on the **raw bytes** of one waveform mipmap level (5 MiB; see the design notes).
pub(crate) const MAX_MIPMAP_PAYLOAD: usize = 5 * 1024 * 1024;

/// Coarsens from the requested mipmap level until it fits the budget; returns `(level, binary)`.
/// The caller must still check `len()`: it may remain over budget (terminal).
fn mipmap_level_within_budget(
    requested: usize,
    mut encode: impl FnMut(usize) -> Vec<u8>,
) -> (usize, Vec<u8>) {
    let mut level = requested.min(MAX_MIPMAP_LEVEL);
    let mut bytes = encode(level);
    while bytes.len() > MAX_MIPMAP_PAYLOAD && level < MAX_MIPMAP_LEVEL {
        let next_level = level + 1;
        let next = encode(next_level);
        // `to_binary_level` clamps out-of-range requests to the coarsest level, so "one
        // coarser" may save nothing; stop instead of re-encoding the data up to the limit.
        if next.len() >= bytes.len() {
            break;
        }
        level = next_level;
        bytes = next;
    }
    (level, bytes)
}

/// Index of the coarsest mipmap level (`to_binary_level` clamps coarser requests to it).
/// One constant serves both the step-down end point and the request upper bound.
pub(crate) const MAX_MIPMAP_LEVEL: usize = 2;

/// Lane for a command.
pub(crate) fn lane(command: &str) -> Lane {
    if SLOW_COMMANDS.contains(&command) {
        Lane::Slow
    } else {
        Lane::Actor
    }
}

/// Whether the command runs on the slow lane (the `webview` ledger reads this too).
pub(crate) fn is_slow(command: &str) -> bool {
    lane(command) == Lane::Slow
}

/// The slow-lane arm for `command`, separate from [`dispatch_slow`] so a test can prove every
/// table entry has an arm without running it (the benchmark takes minutes on headless CI).
pub(crate) fn slow_dispatch_target(
    command: &str,
) -> Option<(&'static str, fn() -> Result<Value, String>)> {
    match command {
        "run_vocoder_benchmark" => Some(("run_vocoder_benchmark", || {
            hifishifter_kernel::nsf_hifigan_onnx::run_benchmark().and_then(value)
        })),
        _ => None,
    }
}

pub(crate) fn dispatch_slow(command: &str, _args: &Value) -> Option<Result<Value, String>> {
    slow_dispatch_target(command).map(|(_, run)| run())
}

// Regression diagnostics compile only under cfg(test); the product grouped-history path runs
// in the loaded branch.
#[cfg(test)]
#[path = "commands_tests.rs"]
mod undo_group_diagnostic;
fn value<T: serde::Serialize>(input: T) -> Result<Value, String> {
    serde_json::to_value(input).map_err(|e| e.to_string())
}
fn args<T: serde::de::DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|e| format!("invalid editor arguments: {e}"))
}

fn syllable_payload(
    clip_id: &str,
    take_id: &str,
    analysis: Option<&hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>,
    window: (f64, f64),
) -> Value {
    json!({
        "ok": true,
        "clipId": clip_id,
        "takeId": take_id,
        "sourceSpansSec": analysis.map(|a| a.source_spans_sec.iter().map(|s| {
            json!({"startSec": s.start_sec, "endSec": s.end_sec, "midiNote": s.midi_note})
        }).collect::<Vec<_>>()).unwrap_or_default(),
        "sourceNotes": analysis.map(|a| a.source_spans_sec.iter().map(|s| s.midi_note).collect::<Vec<_>>()).unwrap_or_default(),
        "analyzedWindowSec": analysis.map_or(
            [window.0.min(window.1), window.0.max(window.1)],
            |a| a.analyzed_window_sec
        ),
        "algorithm": analysis.map(|a| a.algorithm.clone()).unwrap_or_else(|| {
            hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.to_string()
        }),
        "algorithmVersion": analysis
            .map(|a| a.algorithm_version)
            .unwrap_or(hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION),
        "analyzed": analysis.is_some(),
    })
}

/// Analyses a batch on the syllable slow lane grouped by source file; progress counts windows,
/// not clips; each clip is still committed through its own identity gate.
pub(crate) fn analyze_syllables_batch(
    requests: Vec<super::session::SyllableAnalysisRequest>,
    total_clips: usize,
) -> Vec<(
    super::session::SyllableAnalysisRequest,
    Result<Value, String>,
)> {
    // A new analysis starts un-cancelled; cancellation is an edge event and must not stick.
    hifishifter_kernel::pitch_analysis::resume_syllable_analysis();
    let request_count = requests.len();
    let total_clips = total_clips.max(request_count);
    let pending: Vec<Option<super::session::SyllableAnalysisRequest>> =
        requests.into_iter().map(Some).collect();
    let mut results: Vec<Option<Result<Value, String>>> = (0..total_clips).map(|_| None).collect();
    let mut groups: std::collections::BTreeMap<String, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (index, slot) in pending.iter().enumerate() {
        let Some(request) = slot else { continue };
        let Some(clip) = request
            .snapshot
            .clips
            .iter()
            .find(|clip| clip.id == request.clip_id)
        else {
            results[index] = Some(Err("clip_not_found".into()));
            continue;
        };
        let Some(take) = clip.takes.iter().find(|take| take.id == request.take_id) else {
            results[index] = Some(Err("take_not_found".into()));
            continue;
        };
        // MIDI notes have exact bounds and must not be overridden by audio estimates; return an
        // explicit "no analyzable audio" result so the actor decides.
        if take
            .midi_note_data
            .as_ref()
            .is_some_and(|notes| !notes.is_empty())
            || (take.source_path.is_none() && clip.source_path().is_none())
        {
            results[index] = Some(Ok(syllable_skipped_payload(request)));
            continue;
        }
        groups
            .entry(request.source_path.clone())
            .or_default()
            .push(index);
    }
    let pad = hifishifter_kernel::game_onnx::GAME_WINDOW_PAD_SEC;
    let mut total_windows = 0usize;
    for indices in groups.values() {
        let windows = batch_windows(&pending, indices);
        total_windows += hifishifter_kernel::game_onnx::merged_window_count(&windows, pad).max(1);
    }
    let mut completed_windows = 0usize;
    // Clips with an up-to-date analysis skip the slow lane but already count as completed.
    let mut completed_clips = total_clips.saturating_sub(request_count);
    let model_dir = hifishifter_kernel::game_onnx::resolve_model_dir();
    for indices in groups.values() {
        let windows = batch_windows(&pending, indices);
        let group_windows =
            hifishifter_kernel::game_onnx::merged_window_count(&windows, pad).max(1);
        let group_clips = indices.len();
        publish_batch_progress(
            completed_windows,
            total_windows,
            completed_clips,
            total_clips,
            "diffusion",
        );
        let source_path = pending[indices[0]]
            .as_ref()
            .map(|request| request.source_path.clone())
            .unwrap_or_default();
        let analysed = match model_dir.as_deref() {
            Some(dir) => hifishifter_kernel::game_onnx::analyze_source_windows(
                std::path::Path::new(&source_path),
                dir,
                &windows,
                pad,
                hifishifter_kernel::game_onnx::GameInferenceConfig::default(),
                &hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled,
                &|done, _total| {
                    publish_batch_progress(
                        completed_windows + done,
                        total_windows,
                        completed_clips,
                        total_clips,
                        "diffusion",
                    );
                },
            ),
            None => Err("GAME model unavailable".into()),
        };
        match analysed {
            Ok(per_window) => {
                for (offset, index) in indices.iter().enumerate() {
                    let request = pending[*index].as_ref().expect("pending slot");
                    let spans = hifishifter_kernel::game_onnx::full_source_voiced_spans(
                        per_window.get(offset).map(Vec::as_slice).unwrap_or(&[]),
                    )
                    .into_iter()
                    .map(|span| hifishifter_kernel::pitch_analysis::SyllableSpan {
                        start_sec: span.0,
                        end_sec: span.1,
                        midi_note: Some(span.2),
                        event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                            span.0, span.1,
                        )),
                    })
                    .collect::<Vec<_>>();
                    results[*index] = Some(Ok(syllable_spans_payload(
                        request,
                        spans,
                        hifishifter_kernel::game_onnx::GAME_ALGORITHM,
                        hifishifter_kernel::game_onnx::GAME_ALGORITHM_VERSION,
                    )));
                }
            }
            Err(error) => {
                if hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled() {
                    for index in indices {
                        results[*index] = Some(Err("analysis_cancelled".into()));
                    }
                    break;
                }
                log::warn!("GAME batch syllable analysis failed: {error}");
                for index in indices {
                    let request = pending[*index].as_ref().expect("pending slot");
                    let Some(clip) = request
                        .snapshot
                        .clips
                        .iter()
                        .find(|clip| clip.id == request.clip_id)
                    else {
                        results[*index] = Some(Err("clip_not_found".into()));
                        continue;
                    };
                    match vad_fallback_spans(request, clip) {
                        Ok(spans) => {
                            results[*index] = Some(Ok(syllable_spans_payload(
                                request,
                                spans,
                                hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM,
                                hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
                            )));
                        }
                        Err(error) => results[*index] = Some(Err(error)),
                    }
                }
            }
        }
        completed_windows += group_windows;
        completed_clips += group_clips;
        publish_batch_progress(
            completed_windows,
            total_windows,
            completed_clips,
            total_clips,
            "projecting",
        );
    }
    hifishifter_kernel::pitch_analysis::set_syllable_analysis_progress(None);
    pending
        .into_iter()
        .zip(results)
        .map(|(request, result)| {
            (
                request.expect("pending request"),
                result.unwrap_or_else(|| Err("analysis_missing".into())),
            )
        })
        .collect()
}

fn batch_windows(
    pending: &[Option<super::session::SyllableAnalysisRequest>],
    indices: &[usize],
) -> Vec<(f64, f64)> {
    indices
        .iter()
        .map(|index| {
            let request = pending[*index].as_ref().expect("pending slot");
            (
                request.source_window.0.min(request.source_window.1),
                request.source_window.0.max(request.source_window.1),
            )
        })
        .collect()
}

fn publish_batch_progress(
    completed_windows: usize,
    total_windows: usize,
    completed_clips: usize,
    total_clips: usize,
    stage: &str,
) {
    let progress = if total_windows == 0 {
        0.0
    } else {
        (completed_windows as f32 / total_windows as f32).clamp(0.0, 1.0)
    };
    hifishifter_kernel::pitch_analysis::set_syllable_analysis_progress(Some(
        hifishifter_kernel::pitch_analysis::SyllableAnalysisProgress {
            active: true,
            clip_id: String::new(),
            clip_name: String::new(),
            progress,
            stage: stage.into(),
            algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
            message: Some(format!("{completed_clips}/{total_clips} clips")),
            completed_clips: Some(completed_clips as u32),
            total_clips: Some(total_clips as u32),
        },
    ));
}

fn syllable_skipped_payload(request: &super::session::SyllableAnalysisRequest) -> Value {
    syllable_spans_payload(
        request,
        Vec::new(),
        hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM,
        hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
    )
}

fn syllable_spans_payload(
    request: &super::session::SyllableAnalysisRequest,
    spans: Vec<hifishifter_kernel::pitch_analysis::SyllableSpan>,
    algorithm: &str,
    algorithm_version: u32,
) -> Value {
    let window_start = request.source_window.0.min(request.source_window.1);
    let window_end = request.source_window.0.max(request.source_window.1);
    json!({
        "clipId": request.clip_id,
        "takeId": request.take_id,
        "sourceSpansSec": spans.iter().map(|span| json!({
            "startSec": span.start_sec,
            "endSec": span.end_sec,
            "midiNote": span.midi_note,
        })).collect::<Vec<_>>(),
        "sourceNotes": spans.iter().map(|span| span.midi_note).collect::<Vec<_>>(),
        "analyzedWindowSec": [window_start, window_end],
        "algorithm": algorithm,
        "algorithmVersion": algorithm_version,
        // Empty spans mean "no voicing detected", not failure; the actor keeps the old cache.
        "analyzed": !spans.is_empty(),
    })
}

fn vad_fallback_spans(
    request: &super::session::SyllableAnalysisRequest,
    clip: &hifishifter_kernel::state::Clip,
) -> Result<Vec<hifishifter_kernel::pitch_analysis::SyllableSpan>, String> {
    // Falling back to VAD is correct, but the UI must show VAD is in use instead of
    // sitting at GAME's 2%.
    hifishifter_kernel::pitch_analysis::set_syllable_analysis_progress(Some(
        hifishifter_kernel::pitch_analysis::SyllableAnalysisProgress {
            active: true,
            clip_id: request.clip_id.clone(),
            clip_name: clip.name.clone(),
            progress: 0.9,
            stage: "vad_fallback".into(),
            algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
            message: Some("GAME unavailable; segmenting with VAD instead".into()),
            completed_clips: None,
            total_clips: None,
        },
    ));
    let (level, pitch) =
        hifishifter_kernel::pitch_analysis::clip_analysis::analyze_clip_for_syllables_isolated(
            clip,
            request.frame_period_ms,
            &hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled,
        )
        .ok_or("source_missing")?;
    let spans = hifishifter_kernel::pitch_analysis::estimate_syllable_spans(
        &level,
        &pitch,
        request.frame_period_ms,
        hifishifter_kernel::pitch_analysis::SyllableConfig::default(),
    );
    let (start, end) = (
        request.source_window.0.min(request.source_window.1),
        request.source_window.0.max(request.source_window.1),
    );
    Ok(spans
        .into_iter()
        .filter(|span| span.end_sec > start && span.start_sec < end)
        .collect())
}
#[cfg(test)]
mod lane_tests;

/// Build one MIDI take's Standard MIDI File bytes for the plug-in MCP export
/// surface. Runs on the actor thread; the MCP handler validates the output path
/// and publishes the returned bytes atomically.
fn mcp_build_midi_export(session: &EditorSession, input: &Value) -> Result<Value, String> {
    use hifishifter_mcp_edit::draft::Failure;
    let clip_id = input["clipId"]
        .as_str()
        .ok_or("clipId is required")?
        .to_owned();
    let take_id = input["takeId"].as_str();
    let revision = session.mcp_revision();
    let timeline = session
        .timeline
        .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
        .clone();
    let (clip, take, data) =
        match hifishifter_mcp_edit::midi::select_midi_take(&timeline, &clip_id, take_id) {
            Ok(value) => value,
            Err(error) => return Ok(error.value()),
        };
    let note_indices: Option<Vec<usize>> = match &input["noteIndices"] {
        Value::Null => None,
        value => Some(
            serde_json::from_value::<Vec<usize>>(value.clone())
                .map_err(|_| "noteIndices must be an array of non-negative integers".to_string())?,
        ),
    };
    let mut export_data = data.clone();
    if let Some(indices) = note_indices {
        if indices.is_empty() {
            return Ok(Failure::new(
                "INVALID_ARGUMENT",
                "note_indices must not be empty when provided",
            )
            .value());
        }
        if indices.len() > hifishifter_mcp_contract::MAX_ID_ARRAY_ITEMS {
            return Ok(
                Failure::new("MCP_RESOURCE_LIMIT", "note_indices exceeds the item budget").value(),
            );
        }
        let mut picked = Vec::new();
        for index in indices {
            if index >= data.notes.len() {
                return Ok(Failure::new(
                    "INVALID_ARGUMENT",
                    format!("note index {index} is out of range (len {})", data.notes.len()),
                )
                .with_details(json!({
                    "index": index,
                    "note_count": data.notes.len(),
                    "next_action": "Read hfs_query(kind=midi_notes) and use its global index values."
                }))
                .value());
            }
            if !picked.contains(&index) {
                picked.push(index);
            }
        }
        picked.sort_unstable();
        export_data.notes = picked
            .iter()
            .filter_map(|index| data.notes.get(*index).cloned())
            .collect();
        export_data.refresh_hash();
    }
    let bytes =
        match hifishifter_kernel::midi_export::build_midi_take_bytes(&export_data, timeline.bpm) {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Failure::new("SAVE_FAILED", error).value()),
        };
    let start = export_data
        .notes
        .iter()
        .map(|note| note.start_sec)
        .fold(f64::INFINITY, f64::min);
    let end = export_data
        .notes
        .iter()
        .map(|note| note.end_sec)
        .fold(f64::NEG_INFINITY, f64::max);
    use base64::Engine as _;
    Ok(json!({
        "ok": true,
        "revision": revision,
        "clip_id": clip.id,
        "take_id": take.id,
        "bytes_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
        "note_count": export_data.notes.len(),
        "expression_count": export_data.expression.len(),
        "start_sec": if start.is_finite() { Some(start) } else { None },
        "end_sec": if end.is_finite() { Some(end) } else { None },
    }))
}

#[cfg(test)]
mod export_request_tests {
    use super::*;

    /// An explicit path wins, else directory + file name + extension; both request shapes must
    /// land on the same file.
    #[test]
    fn the_export_target_prefers_an_explicit_path_and_otherwise_builds_one() {
        use hifishifter_kernel::encode::OutputFormat;
        let explicit = serde_json::json!({
            "projectOutputPath": "C:/tmp/take.wav",
            "projectOutputDir": "C:/ignored",
            "projectFileName": "ignored",
        });
        assert_eq!(
            export_output_path(&explicit, OutputFormat::Wav).unwrap(),
            std::path::PathBuf::from("C:/tmp/take.wav")
        );
        let composed = serde_json::json!({
            "projectOutputDir": "C:/tmp",
            "projectFileName": "take",
        });
        assert_eq!(
            export_output_path(&composed, OutputFormat::Wav).unwrap(),
            std::path::PathBuf::from("C:/tmp").join("take.wav")
        );
        // A missing directory must be rejected, not guessed.
        assert!(export_output_path(&serde_json::json!({}), OutputFormat::Wav).is_err());
    }

    /// Encoding parameters: an unparseable `encoder` falls back to the legacy `bitDepth` -> WAV.
    #[test]
    fn the_export_spec_falls_back_to_the_legacy_bit_depth() {
        let with_encoder = serde_json::json!({
            "encoder": hifishifter_kernel::encode::OutputSpec::wav_32f(),
        });
        assert_eq!(
            export_spec(&with_encoder).unwrap(),
            hifishifter_kernel::encode::OutputSpec::wav_32f()
        );
        let legacy = serde_json::json!({ "bitDepth": 16 });
        let spec = export_spec(&legacy).unwrap();
        assert_eq!(spec.format, hifishifter_kernel::encode::OutputFormat::Wav);
        assert_eq!(
            spec.wav.bit_depth,
            hifishifter_kernel::encode::WavBitDepth::I16
        );
    }

    /// Separated export must be rejected explicitly, not silently produce stems that differ
    /// from the host's.
    #[test]
    fn separated_export_is_refused_with_a_reason() {
        let request = serde_json::json!({
            "mode": "separated",
            "projectOutputDir": "C:/tmp",
            "projectFileName": "take",
        });
        let error = preview_export_audio_plan(&request).unwrap_err();
        assert!(
            error.contains("separated"),
            "拒绝的理由必须说明是分轨不可用：{error}"
        );
    }

    /// Preflight reports only path and conflicts; it does not render.
    #[test]
    fn the_preview_reports_the_target_and_existing_conflicts() {
        let dir = std::env::temp_dir().join(format!("hfs-export-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let request = serde_json::json!({
            "mode": "project",
            "projectOutputDir": dir.to_string_lossy(),
            "projectFileName": "plan",
        });
        let plan = preview_export_audio_plan(&request).unwrap();
        assert_eq!(plan["ok"], true);
        assert_eq!(plan["mode"], "project");
        let target = plan["targets"][0]["path"].as_str().unwrap();
        assert!(target.ends_with("plan.wav"), "{target}");
        assert!(
            plan["existingPaths"].as_array().unwrap().is_empty(),
            "文件还不存在时不该报冲突"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Export cancel flag. Process-wide: only one export runs per machine at a time (as in the
/// standalone App's `install_export_cancel_flag`); it is memory-heavy and one cancel must stop it.
static EXPORT_CANCEL: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
    std::sync::Mutex::new(None);

/// Parses the encoding parameters of an export request (shares `OutputSpec` with the App).
fn export_spec(
    request: &serde_json::Value,
) -> Result<hifishifter_kernel::encode::OutputSpec, String> {
    // The frontend's `encoder` is the camelCase shape of `OutputSpec`; if it does not parse,
    // fall back to the legacy `bitDepth` -> WAV.
    if let Some(encoder) = request.get("encoder").filter(|value| !value.is_null()) {
        if let Ok(spec) =
            serde_json::from_value::<hifishifter_kernel::encode::OutputSpec>(encoder.clone())
        {
            return Ok(spec);
        }
    }
    let bit_depth = request["bitDepth"].as_u64().unwrap_or(32) as u32;
    Ok(hifishifter_kernel::encode::OutputSpec::wav_legacy(
        bit_depth,
    ))
}

/// Resolves the export target path (`projectOutputPath` first, else directory + file name).
fn export_output_path(
    request: &serde_json::Value,
    format: hifishifter_kernel::encode::OutputFormat,
) -> Result<std::path::PathBuf, String> {
    if let Some(path) = request["projectOutputPath"]
        .as_str()
        .filter(|p| !p.is_empty())
    {
        return Ok(std::path::PathBuf::from(path));
    }
    let dir = request["projectOutputDir"]
        .as_str()
        .filter(|dir| !dir.is_empty())
        .ok_or("projectOutputDir is required")?;
    let name = request["projectFileName"]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or("export");
    Ok(
        std::path::PathBuf::from(dir).join(hifishifter_kernel::encode::with_format_extension(
            name, format,
        )),
    )
}

/// Export plan preflight: computes path and conflicts only, no rendering.
fn preview_export_audio_plan(request: &serde_json::Value) -> Result<Value, String> {
    if request["mode"].as_str().unwrap_or("project") != "project" {
        return Err("separated export is not available in the plug-in".into());
    }
    let spec = export_spec(request)?;
    let path = export_output_path(request, spec.format)?;
    let existing = path.is_file().then(|| path.to_string_lossy().to_string());
    Ok(serde_json::json!({
        "ok": true,
        "mode": "project",
        "targets": [{"trackId": Value::Null, "path": path.to_string_lossy()}],
        "existingPaths": existing.into_iter().collect::<Vec<_>>(),
    }))
}

/// Renders a project range and encodes it to a file; `separated` is unsupported (see the notes).
fn export_audio_to_file(
    session: &EditorSession,
    request: &serde_json::Value,
) -> Result<Value, String> {
    if request["mode"].as_str().unwrap_or("project") != "project" {
        return Err("separated export is not available in the plug-in".into());
    }
    let spec = export_spec(request)?;
    let path = export_output_path(request, spec.format)?;
    if !path.is_absolute() {
        return Err("an absolute export path is required".into());
    }
    if !path.parent().is_some_and(std::path::Path::is_dir) {
        return Err("the export folder does not exist".into());
    }
    let sample_rate = match request["sampleRate"].as_u64() {
        None => 44_100_u32,
        Some(rate) if matches!(rate, 44_100 | 48_000) => rate as u32,
        Some(_) => return Err("unsupported export sample rate".into()),
    };
    let (start_sec, end_sec) = {
        let timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        let range = &request["range"];
        match range["kind"].as_str().unwrap_or("all") {
            "custom" => (
                range["startSec"]
                    .as_f64()
                    .ok_or("a custom export range needs startSec")?,
                range["endSec"]
                    .as_f64()
                    .ok_or("a custom export range needs endSec")?,
            ),
            _ => (0., timeline.project_sec),
        }
    };
    // Same render input as playback (PCM + per-clip params), so export and playback share one
    // mixing math (`RenderInput::mix_interleaved`).
    let input = if session.is_capture() {
        // Capture: geometry and PCM live in capture storage and user curves on the session
        // timeline; only the owner reaches both (see `ExtensionOwner::capture_render_input`).
        session
            .capture_owner()
            .ok_or("the Capture host is gone")?
            // Export requires the curves: a still-loading session would export audio without
            // the user's edits (see `capture_session_pending`).
            .capture_render_input(true)?
            .ok_or("the editor session is still loading; try exporting again in a moment")?
            .3
    } else {
        let document = session.document().ok_or("the ARA document is closed")?;
        let owner = document
            .renderer_owners()
            .into_iter()
            .next()
            .ok_or("no ARA instance is bound to this document yet")?;
        let edits = document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .clone();
        owner.ara_render_input(&document, &edits, false)?.1
    };
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    *EXPORT_CANCEL.lock_or_recover() = Some(cancel.clone());
    let outcome = input.export_range_to_file(crate::render::input::ExportRequest {
        start_sec,
        end_sec,
        output_path: &path,
        spec: &spec,
        sample_rate,
        cancel,
        progress: None,
        apply_pitch_edit: true,
    });
    *EXPORT_CANCEL.lock_or_recover() = None;
    let summary = outcome?;
    log::info!(
        "[ara] exported {:.3}s to {} ({} byte(s))",
        end_sec - start_sec,
        path.display(),
        summary.bytes_written
    );
    Ok(serde_json::json!({
        "ok": true,
        "mode": "project",
        "path": path.to_string_lossy(),
        "format": spec.format.as_name(),
        "output_dir": path
            .parent()
            .map(|parent| parent.to_string_lossy().to_string())
            .unwrap_or_default(),
        "count": 1,
    }))
}

// -- REAPER take pitch <-> HiFiShifter param line (one-shot conversion) --
// The two sides do not stack, so both directions copy; export only zeroes item `D_PITCH`.

/// Drop guard suppressing "auto write take pitch" while an import runs (many early `?` returns).
struct AutoPitchWriteSuppression<'a> {
    session: &'a EditorSession,
}

impl<'a> AutoPitchWriteSuppression<'a> {
    fn begin(session: &'a EditorSession) -> Self {
        session.set_suppress_auto_pitch_write(true);
        Self { session }
    }
}

impl Drop for AutoPitchWriteSuppression<'_> {
    fn drop(&mut self) {
        self.session.set_suppress_auto_pitch_write(false);
    }
}

/// The clip id list from the command arguments.
fn pitch_bridge_clip_ids(input: &Value) -> Result<Vec<String>, String> {
    let ids: Vec<String> = serde_json::from_value(input["clipIds"].clone())
        .map_err(|_| "invalid clip id list".to_string())?;
    if ids.is_empty() || ids.len() > 512 {
        return Err("the pitch bridge needs 1..512 clips".into());
    }
    Ok(ids)
}

/// The single host take this clip is bound to (as `host_edit_target`); strip the namespace
/// prefix first (presentation id vs bare host identity).
fn pitch_bridge_target(
    session: &EditorSession,
    clip_id: &str,
) -> Result<crate::host::HostClipTarget, String> {
    let native_id = clip_id.strip_prefix(&session.namespace).unwrap_or(clip_id);
    let document = session.document().ok_or("host timeline unavailable")?;
    // Order matters: the take-FX instance claims first (it serves only its own take); the
    // track-FX instance would hand the clip to the item's *active* take.
    let owners = document.renderer_owners();
    let (take_fx, others): (Vec<_>, Vec<_>) = owners
        .into_iter()
        .partition(|owner| owner.host_placement().is_take_fx());
    for owner in take_fx.into_iter().chain(others) {
        if let Ok(target) = owner.host_edit_target(native_id) {
            return Ok(target);
        }
    }
    Err("clip has no unique directly bound host take".into())
}

/// Read-only facts one clip needs for bridging (all computed without holding the timeline lock).
struct PitchBridgeClip {
    /// Full clip state, passed unchanged to `compute_clip_export_pitch_offsets` on export.
    clip: Clip,
    /// Timeline clip id (with namespace prefix, as in the command arguments).
    clip_id: String,
    /// The single directly bound host take (resolved once at collection, used by both directions).
    target: crate::host::HostClipTarget,
    root_track: String,
    /// `D_PITCH` in semitones: REAPER's item pitch offset.
    static_semitones: f64,
    /// The take's pitch envelope points (u domain).
    points: Vec<hifishifter_kernel::pitch_bridge::EnvelopePoint>,
    /// Whether the take has any pitch (`D_PITCH != 0` or a non-zero envelope value); batch
    /// import must tell "no pitch" from "pitch 0".
    has_pitch: bool,
}

/// The clip's playback rate (non-finite or non-positive means 1); shared with the session's
/// `auto_pitch_write_fingerprint`.
pub(super) fn pitch_bridge_rate(clip: &Clip) -> f64 {
    if clip.playback_rate().is_finite() && clip.playback_rate() > 0.0 {
        clip.playback_rate() as f64
    } else {
        1.0
    }
}

/// Whether the clip's pitch analysis has landed (decided by `pitch_orig_key`, not "all zero").
fn pitch_bridge_analysis_ready(timeline: &TimelineState, root_track: &str) -> bool {
    timeline
        .params_by_root_track
        .get(root_track)
        .is_some_and(|entry| entry.pitch_orig_key.is_some())
}

/// Whether the command runs in tolerant mode (batch scope). Default is strict: a single
/// clip that cannot map to a host take must error, while a batch must not fail as a whole.
fn pitch_bridge_tolerant(input: &Value) -> bool {
    input["tolerant"].as_bool().unwrap_or(false)
}

/// Collects clip facts. When `tolerant` (batch scope), clips that map to no host take go to
/// `unresolved` instead of failing the batch.
fn pitch_bridge_collect(
    session: &EditorSession,
    clip_ids: &[String],
    tolerant: bool,
) -> Result<(Vec<PitchBridgeClip>, Vec<String>), String> {
    let snapshot = session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    let mut collected = Vec::with_capacity(clip_ids.len());
    let mut unresolved: Vec<String> = Vec::new();
    for clip_id in clip_ids {
        let Some(clip) = snapshot
            .clips
            .iter()
            .find(|clip| clip.id == *clip_id)
            .cloned()
        else {
            if tolerant {
                unresolved.push(clip_id.clone());
                continue;
            }
            return Err("unknown editor clip".into());
        };
        // Resolution is a closure: in tolerant mode any failure affects only that clip.
        let resolved = (|| -> Result<PitchBridgeClip, String> {
            let root_track = snapshot
                .resolve_root_track_id(&clip.track_id)
                .ok_or("clip track has no root parameter line")?;
            let target = pitch_bridge_target(session, clip_id)?;
            // Read both values first: `target` is moved into the struct afterwards.
            let static_semitones = target.geometry.take_pitch;
            let pitch = target.take_pitch_points(&|| true)?;
            let has_pitch = pitch.points.iter().any(|point| point.value.abs() > 1e-6)
                || static_semitones.abs() > 1e-6;
            Ok(PitchBridgeClip {
                clip,
                clip_id: clip_id.clone(),
                target,
                root_track,
                static_semitones,
                points: pitch.points,
                has_pitch,
            })
        })();
        match resolved {
            Ok(entry) => collected.push(entry),
            Err(error) if tolerant => {
                log::debug!("[ara] pitch bridge skipped {clip_id}: {error}");
                unresolved.push(clip_id.clone());
            }
            Err(error) => return Err(error),
        }
    }
    Ok((collected, unresolved))
}

/// Direction 1: REAPER take pitch -> param line; the host side is untouched. Batch scope
/// (`tolerant`) skips unmappable clips and takes without pitch; single clips stay strict.
fn import_host_take_pitch(session: &EditorSession, input: &Value) -> Result<Value, String> {
    let clip_ids = pitch_bridge_clip_ids(input)?;
    let tolerant = pitch_bridge_tolerant(input);
    // No auto write-back during import: its export (`D_PITCH = 0`) would erase the item pitch
    // offset this command keeps on the host side.
    let _suppression = AutoPitchWriteSuppression::begin(session);
    let (clips, mut unresolved) = pitch_bridge_collect(session, &clip_ids, tolerant)?;

    let mut converted = 0usize;
    let mut written_frames = 0usize;
    let mut skipped_frames = 0usize;
    let mut windows: Vec<(String, u32, Vec<f32>, Vec<bool>)> = Vec::new();
    {
        let mut timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let frame_period_ms = timeline.frame_period_ms().max(0.1);
        let mut before_by_root: std::collections::BTreeMap<String, Vec<f32>> =
            std::collections::BTreeMap::new();
        for clip in &clips {
            if tolerant && !clip.has_pitch {
                unresolved.push(clip.clip_id.clone());
                continue;
            }
            timeline.ensure_params_for_root(&clip.root_track);
            let Some(entry) = timeline.params_by_root_track.get_mut(&clip.root_track) else {
                return Err("params_missing".into());
            };
            before_by_root
                .entry(clip.root_track.clone())
                .or_insert_with(|| entry.pitch_edit.clone());
            let start_sec = clip.clip.start_sec.max(0.0);
            let length_sec = clip.clip.length_sec.max(0.0);
            let rate = pitch_bridge_rate(&clip.clip);
            // Same window as export: the written frames must be exactly the clip's own frames.
            let (start_frame, end_frame) = hifishifter_kernel::frame_grid::clip_frame_window(
                start_sec,
                length_sec,
                frame_period_ms,
            );
            let count = end_frame - start_frame;
            let mut wrote_any = false;
            for index in 0..count {
                let frame = start_frame + index;
                let orig = entry.pitch_orig.get(frame).copied().unwrap_or(0.0);
                if !(orig.is_finite() && orig > 0.0) || frame >= entry.pitch_edit.len() {
                    skipped_frames += 1;
                    continue;
                }
                let offset_sec = index as f64 * frame_period_ms / 1000.0;
                let u = hifishifter_kernel::pitch_bridge::offset_to_take_u(offset_sec, rate);
                let value = clip.static_semitones
                    + hifishifter_kernel::pitch_bridge::sample_envelope(&clip.points, u);
                if !value.is_finite() {
                    skipped_frames += 1;
                    continue;
                }
                entry.pitch_edit[frame] = orig + value as f32;
                written_frames += 1;
                wrote_any = true;
            }
            if wrote_any {
                converted += 1;
            }
        }
        for (root, before) in before_by_root {
            let Some(entry) = timeline.params_by_root_track.get(&root) else {
                continue;
            };
            if let Some((start, values, present)) =
                hifishifter_kernel::editor::midi_import::pitch_write_window(
                    &before,
                    &entry.pitch_edit,
                )
            {
                windows.push((root, start, values, present));
            }
        }
    }
    // One command = one undo step (not one per root track). Empty windows push no point.
    if !windows.is_empty() {
        session.checkpoint_authority_step_as(HistoryOp::HostPitchImport.key());
    }
    // Outside the lock: `write_authority_frames` takes the timeline lock again (self-deadlock).
    // The undo point was pushed above, hence `false`.
    for (root, start, values, present) in &windows {
        match session.write_authority_frames(root, "pitch", *start, values, Some(present), false) {
            Some(Ok(_)) => {}
            Some(Err(error)) => return Err(error),
            None => return Err("parameter authority disappeared during the pitch import".into()),
        }
    }
    Ok(json!({
        "ok": true,
        "clips": clip_ids.len(),
        "clipsConverted": converted,
        "framesWritten": written_frames,
        "framesSkipped": skipped_frames,
        "unresolved": unresolved,
    }))
}

/// Schedules one `dyn_orig` assembly for a batch of root tracks. Lock order: call **before**
/// taking the timeline lock (`maybe_schedule_dyn_orig` locks it, as in `editor/params.rs`).
fn schedule_dyn_orig_for_roots<'a>(
    session: &EditorSession,
    roots: impl IntoIterator<Item = &'a str>,
) {
    let mut unique: Vec<&str> = roots.into_iter().collect();
    unique.sort_unstable();
    unique.dedup();
    for root in unique {
        let _ = hifishifter_kernel::pitch_analysis::maybe_schedule_dyn_orig(
            &session.timeline,
            root,
            hifishifter_kernel::gain::GainScope::HostOwned,
        );
    }
}

/// Direction 2: param line -> REAPER take pitch envelope (the param line is not cleared).
/// Batch scope skips clips whose analysis has not landed; `auto` never deletes an existing
/// envelope and skips takes with their own `D_PITCH`.
pub(super) fn export_host_take_pitch(
    session: &EditorSession,
    input: &Value,
) -> Result<Value, String> {
    let clip_ids = pitch_bridge_clip_ids(input)?;
    // Auto mode is always tolerant: a clip without a unique take must not fail the batch, and
    // un-analysed clips must not be written as empty envelopes (that deletes the user's PITCHENV).
    let auto = input["auto"].as_bool().unwrap_or(false);
    let tolerant = pitch_bridge_tolerant(input) || auto;
    let (clips, mut unresolved) = pitch_bridge_collect(session, &clip_ids, tolerant)?;
    // Auto mode skips takes with their own static pitch: export zeroes `D_PITCH`, which would
    // silently lose e.g. a +2 semitone offset the user never asked to touch.
    let clips: Vec<PitchBridgeClip> = if auto {
        clips
            .into_iter()
            .filter(|clip| {
                if clip.static_semitones.abs() <= 1e-6 {
                    return true;
                }
                log::debug!(
                    "[pitch] auto take-pitch write skips {}: the take carries its own D_PITCH={} semitones",
                    clip.clip_id,
                    clip.static_semitones
                );
                unresolved.push(clip.clip_id.clone());
                false
            })
            .collect()
    } else {
        clips
    };
    // Energy channel: must run before the timeline lock below (`maybe_schedule_dyn_orig`
    // takes it again).
    schedule_dyn_orig_for_roots(session, clips.iter().map(|clip| clip.root_track.as_str()));
    let mut converted = 0usize;
    let mut points_written = 0usize;
    let mut plans: Vec<(
        &PitchBridgeClip,
        Vec<hifishifter_kernel::pitch_bridge::EnvelopePoint>,
    )> = Vec::new();
    {
        let timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let frame_period_ms = timeline.frame_period_ms().max(0.1);
        // Resolve the policy once, outside the loop (same result for the whole batch).
        let fill_policy =
            hifishifter_kernel::pitch_editing::take_pitch_fill_policy(frame_period_ms);
        for clip in &clips {
            // Batch scope: skip clips whose analysis has not landed (an empty envelope would
            // delete the user's). Auto mode relies on the empty-envelope guard below instead.
            if tolerant && !auto && !pitch_bridge_analysis_ready(&timeline, &clip.root_track) {
                unresolved.push(clip.clip_id.clone());
                continue;
            }
            // Single clips keep the original semantics. Unvoiced frames are filled here: a host
            // envelope is a continuous signal (see `compute_clip_take_pitch_offsets`).
            let offsets = hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
                &timeline,
                &clip.clip,
                &fill_policy,
            )
            .unwrap_or_default();
            let points = hifishifter_kernel::pitch_bridge::build_take_pitch_points(
                &offsets,
                frame_period_ms,
                clip.clip.length_sec.max(0.0),
                pitch_bridge_rate(&clip.clip),
            );
            // Auto mode never deletes an existing envelope (empty points delete `<PITCHENV>`): it
            // cannot tell "user flattened the line" from "original line not assembled yet".
            if auto && points.is_empty() && !clip.points.is_empty() {
                // Per-clip loop logs at trace only; `unresolved` already carries the full list.
                log::trace!(
                    "[pitch] auto take-pitch write keeps the existing envelope of {} (nothing to write)",
                    clip.clip_id
                );
                unresolved.push(clip.clip_id.clone());
                continue;
            }
            plans.push((clip, points));
        }
    }
    // Arrange once per batch: envelope-only edits call no `UpdateItem`, structural changes one
    // per clip, `UpdateArrange` once at the end.
    let mut item_updates = 0usize;
    let mut envelope_only = 0usize;
    let mut arrange_target: Option<&crate::host::reaper::HostClipTarget> = None;
    for (clip, points) in plans {
        // Reuse the target resolved (and GUID-checked) at collection; re-resolving could hit a
        // clip the host deleted or re-takes in between and write the wrong object.
        let target = &clip.target;
        let outcome = target.write_take_pitch_points(&points, &|| true)?;
        let mut changed_item = outcome.changed_item;
        // Reset the item pitch offset (`D_PITCH` stacks with the envelope; folded into
        // `pitch_edit` on import). Skipped when 0.
        if clip.static_semitones.abs() > 1e-6 {
            target.set_take(c"D_PITCH", 0., &|| true)?;
            changed_item = true;
        }
        if changed_item {
            target.update_item_only(&|| true)?;
            item_updates += 1;
        } else {
            envelope_only += 1;
        }
        arrange_target = Some(target);
        points_written += outcome.points_written;
        converted += 1;
    }
    if let Some(target) = arrange_target {
        target.update_arrange(&|| true)?;
    }
    Ok(json!({
        "ok": true,
        "clips": clip_ids.len(),
        "clipsConverted": converted,
        "pointsWritten": points_written,
        "envelopeOnly": envelope_only,
        "itemUpdates": item_updates,
        "unresolved": unresolved,
    }))
}

/// Per-clip source pitch reference curve (same payload as the App's
/// `build_clip_pitch_data_payload`); clips without analysed data are omitted.
fn clip_pitch_data(session: &EditorSession, input: &Value) -> Result<Value, String> {
    const MAX_CLIPS: usize = 512;
    /// Maximum frames per curve (5 ms per frame, i.e. 10 minutes).
    const MAX_FRAMES_PER_CLIP: usize = 120_000;
    /// Total frame budget per request: this runs on the actor thread and tens of MB of JSON
    /// would stall the UI. Clips over budget are skipped (the frontend asks again later).
    const MAX_FRAMES_TOTAL: usize = 600_000;
    let clip_ids: Vec<String> = serde_json::from_value(input["clipIds"].clone())
        .map_err(|_| "invalid clip id list".to_string())?;
    if clip_ids.is_empty() || clip_ids.len() > MAX_CLIPS {
        return Err(format!("the pitch data request needs 1..{MAX_CLIPS} clips"));
    }
    let timeline = session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let period = timeline.frame_period_ms().max(0.1);
    let mut payloads = Vec::new();
    // Also report clips that were not delivered: a pull otherwise cannot tell "clip missing"
    // (wait for geometry) from "curve not ready" (wait for analysis); the retry cadences differ.
    let mut missing = Vec::new();
    let mut budget = MAX_FRAMES_TOTAL;
    for clip_id in clip_ids {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == clip_id) else {
            missing.push(clip_id);
            continue;
        };
        // The curve comes from the per-clip content cache, not the root-track composite
        // (same constructor as the App: `pitch_analysis::curve::build_clip_pitch_curve`).
        let Some(curve) = hifishifter_kernel::pitch_analysis::curve::build_clip_pitch_curve(
            &timeline, clip, period,
        ) else {
            missing.push(clip_id);
            continue;
        };
        if curve.midi_curve.len() > MAX_FRAMES_PER_CLIP || curve.midi_curve.len() > budget {
            missing.push(clip_id);
            continue;
        }
        budget -= curve.midi_curve.len();
        // Pull and push share one sequence space (`clip_pitch_emit_identity`).
        let (geometry_key, emit_seq) = session.clip_pitch_emit_identity(clip);
        payloads.push(json!({
            "clip_id": curve.clip_id,
            "curve_start_sec": curve.curve_start_sec,
            "source_window_sec": curve.source_window_sec,
            "midi_curve": curve.midi_curve,
            "frame_period_ms": curve.frame_period_ms,
            "geometry_key": geometry_key,
            "emit_seq": emit_seq,
        }));
    }
    Ok(json!({"ok": true, "payloads": payloads, "missing": missing}))
}

/// Quick export of the **selected clips**: the range is their union on project time and the
/// rest follows the same path (rendering and encoding unchanged, see `export_audio_to_file`).
fn quick_export_selected_clips(
    session: &EditorSession,
    request: &serde_json::Value,
) -> Result<Value, String> {
    let clip_ids: Vec<String> = serde_json::from_value(request["clipIds"].clone())
        .map_err(|_| "invalid clip id list".to_string())?;
    let (start_sec, end_sec) = {
        let timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let mut range: Option<(f64, f64)> = None;
        for clip in timeline
            .clips
            .iter()
            .filter(|clip| clip_ids.contains(&clip.id))
        {
            let lo = clip.start_sec;
            let hi = clip.start_sec + clip.length_sec;
            range = Some(match range {
                Some((a, b)) => (a.min(lo), b.max(hi)),
                None => (lo, hi),
            });
        }
        range.ok_or("none of the selected clips is in the timeline")?
    };
    export_audio_to_file(
        session,
        &json!({
            "mode": "project",
            "projectOutputDir": request["outputDir"],
            "projectFileName": request["fileName"],
            "range": {"kind": "custom", "startSec": start_sec, "endSec": end_sec},
            "encoder": request.get("encoder").cloned().unwrap_or(Value::Null),
        }),
    )
}

/// MIDI input path rule: an absolute path the user just picked in `open_midi_dialog`, so no
/// directory authorization is needed.
fn midi_input_path(input: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(input);
    if !path.is_absolute() {
        return Err("an absolute MIDI path is required".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("not a file".into());
    }
    Ok(path)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frames {
    track_id: String,
    param: String,
    start_frame: u32,
    #[serde(default)]
    frame_count: u32,
    stride: Option<u32>,
    binary: Option<bool>,
    with_sentinel: Option<bool>,
    #[serde(default)]
    values: Vec<f32>,
    /// Explicit-edit bitmap, same length as `values`; default all true (old frontends).
    present: Option<Vec<bool>>,
    checkpoint: Option<bool>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Static {
    track_id: String,
    param: String,
    value: Option<f64>,
    checkpoint: Option<bool>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mix {
    track_id: String,
    from: String,
    ranges: Vec<hifishifter_kernel::editor::ConvertRange>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StretchLinked {
    track_id: String,
    mappings: Vec<hifishifter_kernel::state::StretchLinkedRangeSec>,
    checkpoint: Option<bool>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Segment {
    track_id: String,
    start_sec: f64,
    duration_sec: f64,
    columns: usize,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrackPatch {
    track_id: String,
    volume: Option<f32>,
    muted: Option<bool>,
    solo: Option<bool>,
    compose_enabled: Option<bool>,
    pitch_analysis_algo: Option<PitchAnalysisAlgo>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrivateTrackMove {
    track_id: String,
    target_index: usize,
    parent_track_id: Option<String>,
}

/// **Soft** limit of a timeline payload: above it the payload degrades to lite (no waveform
/// preview or MIDI notes) instead of failing against the hard `client::RESPONSE_BUDGET`.
const PAYLOAD_SOFT_LIMIT_BYTES: usize = 6 * 1024 * 1024;

/// Estimates the serialized size of a full payload from its dominant terms (`waveform_preview`
/// and `midi_note_data`), using parsed-heap coefficients.
fn estimated_full_payload_bytes(
    timeline: &hifishifter_kernel::state::model::TimelineState,
) -> usize {
    // Rough base for tracks, project metadata, tempo map and history depth.
    let mut bytes = 16 * 1024;
    for clip in &timeline.clips {
        // Fixed-size fields per clip (id / path / fades / rate / color ...).
        bytes += 1024;
        bytes += clip
            .midi_note_data()
            .as_ref()
            .map_or(0, |notes| notes.len() * 96);
        for take in &clip.takes {
            bytes += 256;
            bytes += take
                .midi_note_data
                .as_ref()
                .map_or(0, |notes| notes.len() * 96);
        }
    }
    bytes
}

/// Builds the original payload, including the real local dirty flag and history depth, without
/// faking a project file path.
pub(crate) fn payload(session: &EditorSession, lite: bool) -> Result<Value, String> {
    let (position, _) = session.transport();
    let timeline = session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    // Decide here, not at delivery: only here is `TimelineState` still available (once it is
    // a `Value`, degrading is impossible). The criterion is the estimated size.
    let estimated = if lite {
        0
    } else {
        estimated_full_payload_bytes(&timeline)
    };
    let degraded = !lite && estimated > PAYLOAD_SOFT_LIMIT_BYTES;
    if degraded {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "gui_payload_lite",
            format_args!(
                "[gui] timeline payload degraded to lite: estimated {} KiB > {} KiB \
                 (clips={}); waveform previews and MIDI notes are omitted from this frame",
                estimated / 1024,
                PAYLOAD_SOFT_LIMIT_BYTES / 1024,
                timeline.clips.len()
            ),
        );
    }
    let mut payload = if lite || degraded {
        timeline.to_payload_lite()
    } else {
        timeline.to_payload()
    };
    // The editor fetches waveform mipmaps through the binary API. Repeating
    // previews in every timeline reply floods the UI thread and WebView heap.
    for clip in &mut payload.clips {
        clip.waveform_preview = None;
    }
    payload.playhead_sec = position.max(0.);
    // Param model version ("do curves need refetching"), not the edit generation; do not fold
    // geometry into `generation`, which also drives `dirty`.
    payload.params_revision = Some(session.params_revision());
    let (undo, redo) = history_depths_of(&session.history.lock_or_recover());
    payload.undo_depth = Some(undo);
    payload.redo_depth = Some(redo);
    let project = session.project.lock_or_recover().clone();
    payload.project = Some(hifishifter_kernel::models::ProjectMetaPayload {
        // The mode name must be truthful: a Capture instance and an ARA document differ.
        name: if session.is_capture() {
            "HiFiShifter Capture"
        } else {
            "HiFiShifter ARA"
        }
        .into(),
        path: None,
        dirty: session.generation.load(Ordering::Acquire)
            != session.applied.load(Ordering::Acquire),
        recent: vec![],
        notes_markdown: project.notes_markdown,
        base_scale: project.base_scale,
        use_custom_scale: project.use_custom_scale,
        custom_scale: project.custom_scale,
        beats_per_bar: project.beats_per_bar,
        time_signature_denominator: project.time_signature_denominator,
        grid_size: project.grid_size,
        stretch_algorithm_override: project.stretch_algorithm_override,
        hifigan_mel_stretch_override: project.hifigan_mel_stretch_override,
        save_undo_history: project.save_undo_history,
    });
    drop(timeline);
    let mut result = value(payload)?;
    session.decorate_host_fades(&mut result);
    // Host audio readout (language-neutral class): lets the GUI explain blank clips (see
    // `render::extension::HostAudioState`).
    session.decorate_host_audio(&mut result);
    Ok(result)
}
pub(crate) fn history_state(session: &EditorSession) -> Value {
    let history = session.history.lock_or_recover();
    let (undo, redo) = history_depths_of(&history);
    let records: Vec<_> = history
        .records
        .iter()
        .map(|r| json!({"label":r.label,"atMs":r.at_ms}))
        .collect();
    // `backend` discriminates `label`: op key (localized) for a local stack, verbatim for a host.
    json!({"ok":true,"backend":"local","position":history.position,"undoDepth":undo,"redoDepth":redo,
        "records":if records.is_empty() {vec![json!({"label":null,"atMs":history.started_at_ms})]} else {records}})
}
fn track_exists(session: &EditorSession, track: &str) -> Result<(), String> {
    if session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks
        .iter()
        .any(|t| t.id == track)
    {
        Ok(())
    } else {
        Err("unknown host track".into())
    }
}
fn budget(start: u32, count: usize) -> Result<(), String> {
    if count > 1_000_000
        || (start as usize)
            .checked_add(count)
            .is_none_or(|n| n > 1_000_000)
    {
        return Err("parameter frame budget exceeded".into());
    }
    Ok(())
}
/// Retryable neutral value for `get_param_frames` during the load window (not an `Err`).
fn neutral_param_frames(input: &Value) -> Value {
    json!({
        "ok": false,
        "retryable": true,
        "retryAfterMs": 250,
        "root_track_id": "",
        "param": input["param"].as_str().unwrap_or_default(),
        "frame_period_ms": 5.0,
        "start_frame": input["startFrame"].as_u64().unwrap_or(0),
        "orig": [],
        "edit": [],
        "edited": [],
    })
}

/// Retryable neutral value for `get_static_param` during the load window (same contract as
/// `neutral_param_frames`).
fn neutral_static_param(input: &Value) -> Value {
    json!({
        "ok": false,
        "retryable": true,
        "retryAfterMs": 250,
        "root_track_id": "",
        "param": input["param"].as_str().unwrap_or_default(),
        "value": 0.0,
    })
}

/// Plugin surface profile (same shape as the App's `get_surface_profile`). A process-level
/// constant, so it must be answered before the load gate.
fn plugin_surface_profile() -> Value {
    json!({
        "form": "desktop",
        "os": std::env::consts::OS,
        "input": {
            "primary": "pointer",
            "hover": true,
            "wheel": true,
            "secondary_button": true,
            "modifier_keys": true,
            "pressure": true,
            "multi_touch": true,
            "two_finger_gesture": false,
            "long_press_menu": false,
        },
        "viewport": {
            "safe_area": false,
            "insets": {"top": 0, "right": 0, "bottom": 0, "left": 0},
            "resizable": true,
            "multi_window": true,
        },
        "storage": {
            "path_access": true,
            "sandboxed": false,
            "import_copies": false,
            "reveal_in_folder": true,
            "share_sheet": true,
        },
        "audio": {
            "output": true,
            "microphone": false,
            "background": false,
            "focus_events": false,
        },
        "capabilities": {},
    })
}

fn after_write(session: &EditorSession, result: Value) -> Result<Value, String> {
    // One log line for every rejected curve write (the hottest path, once per frame while
    // dragging), rate-limited by a fixed key: one line per 10 s with the suppressed count.
    if result["ok"] == false {
        let message = result["error"]
            .as_str()
            .unwrap_or("parameter operation rejected")
            .to_owned();
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "cmd_failed:write",
            format_args!("[cmd] write rejected: {message}"),
        );
        return Err(message);
    }
    // Success is answered by `result["ok"]`, not `session.error` (a stale session error would
    // roll back applied strokes).
    session.emit_history_state();
    session.notify_timeline();
    Ok(result)
}

/// Epilogue after the plugin-owned musical context changes: project it onto the GUI timeline
/// at once and invalidate in-flight renders (the scale is part of the render cache key).
fn after_musical_context_write(session: &EditorSession) {
    let Some(document) = session.document() else {
        return;
    };
    document.project_plugin_musical_context_locked(
        &mut session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline),
    );
    document.render_epoch.fetch_add(1, Ordering::AcqRel);
}
/// Peak file of one source; `Ok(None)` = not ready yet (empty payload), denied = an error.
fn peaks(
    session: &EditorSession,
    path: &str,
) -> Result<Option<std::sync::Arc<hifishifter_kernel::hfspeaks_v2::HfsPeakFile>>, String> {
    match session.check_source(path) {
        crate::editor::session::SourceCheck::Ready => {}
        crate::editor::session::SourceCheck::NotYetAuthorized => return Ok(None),
        crate::editor::session::SourceCheck::Denied => {
            return Err("source is not authorized by this ARA session".into())
        }
    }
    if let Some(found) = session.peaks.lock_or_recover().get(path).cloned() {
        return Ok(Some(found));
    }
    let result = std::sync::Arc::new(hifishifter_kernel::hfspeaks_v2::compute_mipmap_peaks(
        std::path::Path::new(path),
    )?);
    let mut cache = session.peaks.lock_or_recover();
    let total: u64 = cache.values().map(|p| p.estimated_byte_size()).sum();
    if total.saturating_add(result.estimated_byte_size()) > 64 * 1024 * 1024 {
        cache.clear();
    }
    cache.insert(path.into(), result.clone());
    Ok(Some(result))
}

/// Read-only startup data has no document/PCM dependency and can bypass the actor.
pub(crate) fn startup_settings(command: &str) -> Option<Value> {
    match command {
        "get_ui_settings" => Some(json!(crate::settings_store::settings())),
        "ui_kv_dump" => Some(json!(crate::settings_store::frontend_prefs())),
        "get_log_settings" => Some(super::log_settings::get_log_settings()),
        _ => None,
    }
}

/// Plain-text clipboard write: inline on the UI thread, no host PCM / EditorSession needed.
/// Returns the same `{ok,error}` shape, so the frontend need not branch on host mode.
pub(crate) fn startup_clipboard_text(input: &Value) -> Value {
    let Some(text) = input["text"].as_str() else {
        return json!({"ok":false,"error":"clipboard text required"});
    };
    if let Err(reason) = hifishifter_clipboard::system_clipboard::validate_clipboard_text(text) {
        return json!({"ok":false,"error":reason});
    }
    match hifishifter_clipboard::system_clipboard::write_text(text) {
        Ok(()) => json!({"ok":true}),
        Err(error) => json!({"ok":false,"error":error}),
    }
}

/// Actor thread only. Unavailable host PCM, unknown commands and missing platform capabilities
/// all fail with an explicit error.
pub(super) fn dispatch(
    session: &EditorSession,
    command: &str,
    input: Value,
) -> Result<Value, String> {
    if let Some(settings) = startup_settings(command) {
        return Ok(settings);
    }
    if command == "set_log_settings" {
        return Ok(super::log_settings::set_log_settings(&input));
    }
    match command {
        "list_directory"
        | "stat_paths"
        | "get_audio_file_info"
        | "read_audio_preview"
        | "get_media_audio_streams"
        | "collect_folder_media"
        | "search_files_recursive"
        | "create_directory"
        | "rename_path"
        | "delete_paths"
        | "reveal_paths_in_file_manager"
        | "open_path_with_default_app" => return session.browser_command(command, &input),
        // Settings live in the process-level `settings_store`: they belong to the user, not to
        // one ARA document, and share the App's config file.
        "get_ui_settings" => return value(crate::settings_store::settings()),
        "save_ui_settings" => {
            return value(crate::settings_store::save_settings_patch(
                &input["settings"],
            )?)
        }
        // Frontend prefs (the former localStorage `hifishifter.*` keys): batch API (read all at
        // startup, debounced batch writes) to avoid a round trip per change.
        "ui_kv_dump" => return value(crate::settings_store::frontend_prefs()),
        "ui_kv_put" => {
            let patch: std::collections::BTreeMap<String, String> = args(input["patch"].clone())?;
            if patch.len() > 512 {
                return Err("too many preference keys in one write".into());
            }
            return value(crate::settings_store::save_frontend_prefs(patch));
        }
        "ui_kv_delete" => {
            let keys: Vec<String> = args(input["keys"].clone())?;
            if keys.len() > 512 {
                return Err("too many preference keys in one delete".into());
            }
            return value(crate::settings_store::delete_frontend_prefs(&keys));
        }
        "get_about_info" => {
            // Field-for-field the same as the standalone App: the frontend `AboutDialog` only
            // accepts this key set.
            return Ok(hifishifter_kernel::build_info::about_payload(
                crate::plugin_form_label(session.capture_owner().as_deref()),
                crate::VERSION,
            ));
        }
        "plugin_get_apply_state" => return Ok(session.state()),
        // 插件 MCP Hub：进程级单例、默认关闭、每次启用生成新 token；权限按 target 授权。
        // 每个返回 PluginMcpStatus 的命令都走同一个 status_for_session 装饰函数，
        // 这样 enable/disable/set_permissions 之后对话框也能立刻看到 current_target_id。
        "plugin_mcp_status" => {
            return Ok(crate::mcp::hub::status_for_session(Some(session)));
        }
        "plugin_mcp_enable" => {
            crate::mcp::hub::enable()?;
            return Ok(crate::mcp::hub::status_for_session(Some(session)));
        }
        "plugin_mcp_disable" => {
            crate::mcp::hub::disable();
            return Ok(crate::mcp::hub::status_for_session(Some(session)));
        }
        "plugin_mcp_set_preferences" => {
            let patch: crate::mcp::PreferencesPatch = args(input)?;
            if let Some(enabled) = patch.token_enabled {
                crate::mcp::hub::set_token_enabled(enabled)?;
            }
            return Ok(crate::mcp::hub::status_for_session(Some(session)));
        }
        "plugin_mcp_set_permissions" => {
            let patch: crate::mcp::PermissionsPatch = args(input["permissions"].clone())?;
            let target_id = input["target_id"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| session.mcp_target_id())
                .ok_or("plugin MCP permissions require a live target")?;
            crate::mcp::hub::set_permissions_for_target(&target_id, patch)?;
            return Ok(crate::mcp::hub::status_for_session(Some(session)));
        }
        "plugin_mcp_test_connection" => {
            return Ok(crate::mcp::hub::test_connection());
        }
        "plugin_mcp_guide_info" => {
            return Ok(crate::mcp::hub::guide_info());
        }
        "plugin_mcp_open_docs" => {
            return crate::mcp::hub::open_docs();
        }
        "plugin_mcp_undo_last_agent_step" => {
            let request = hifishifter_mcp::contract::HistoryRequest {
                expected_revision: session.mcp_revision(),
                action: Some(hifishifter_mcp::contract::HistoryAction::Undo),
                position: None,
                allow_human_undo: None,
            };
            return Ok(session.apply_mcp_history(request));
        }
        // 插件 MCP 的 hfs_edit：在 actor 线程上整批校验并提交（见 session/mcp_edit.rs）。
        "plugin_mcp_edit" => {
            let request: hifishifter_mcp::contract::EditRequest = args(input)?;
            return Ok(session.apply_mcp_edit(request));
        }
        "plugin_mcp_history" => {
            let request: hifishifter_mcp::contract::HistoryRequest = args(input)?;
            return Ok(session.apply_mcp_history(request));
        }
        "plugin_mcp_settings" => {
            let request: hifishifter_mcp::contract::SettingsRequest = args(input)?;
            return Ok(session.apply_mcp_settings(request));
        }
        "plugin_mcp_notebook" => {
            let request: hifishifter_mcp::contract::NotebookRequest = args(input)?;
            return Ok(session.apply_mcp_notebook(request));
        }
        "reply_mcp_view" => {
            let request_id = input["requestId"].as_str().ok_or("requestId missing")?;
            let result = input.get("result").cloned().unwrap_or(Value::Null);
            return Ok(crate::mcp::hub::reply_view(request_id, result));
        }
        // Host link: export the workspace for the standalone App; async (large audio writes),
        // polled via `host_link_status`.
        "host_link_export" => {
            let owner = session
                .capture_owner()
                .ok_or("host link is only available in Capture mode")?;
            return crate::render::link::start_export(owner);
        }
        "host_link_status" => return Ok(crate::render::link::status()),
        "host_link_release" => return Ok(crate::render::link::release()),
        // Help menu "open log folder". Revealing is best effort ([`reveal_directory`]); always
        // return the directory and file paths so the frontend can offer to copy them on failure.
        "open_log_folder" => {
            let dir = crate::diagnostics::log_directory();
            let file = crate::diagnostics::log_file();
            let opened = super::browser_files::reveal_directory(&dir);
            return Ok(json!({
                "ok": true,
                "path": dir.to_string_lossy(),
                "file": file.to_string_lossy(),
                "opened": opened.is_ok(),
            }));
        }
        // Diagnostic export is a slim UI-thread implementation (`webview.rs`); the benchmark is
        // allowed (see `vocoder_ort_session` for the crash mitigations).
        "run_vocoder_benchmark" => {
            // Unreachable: `lane()` routes it to the slow lane (see `SLOW_COMMANDS`). Kept so
            // bypassing `enqueue` fails diagnosably instead of a 31 s inference on the actor.
            return Err("run_vocoder_benchmark must run on the slow lane".into());
        }
        "plugin_history_barrier" => {
            // Barrier before host history jumps: close any begun-but-unended gesture, or its
            // ParamHistory step would commit after the jump and misalign with host entries.
            session.end_undo_group();
            return Ok(json!({"ok":true}));
        }
        "plugin_editor_barrier" => return Ok(json!({"ok":true})),
        "get_timeline_inventory" => {
            // The media-write receipt takes structure only; do not materialize host PCM or run
            // analysis just to display the new GUID.
            if let Some(document) = session.document() {
                session.refresh_ui_geometry(&document, true);
            }
            return payload(session, false);
        }
        "select_track" | "select_clip" => {
            // Selecting a confirmed GUI object need not wait for PCM; a pasted clip is selected
            // first and audio/waveform are filled in the background.
            if let Some(document) = session.document() {
                session.refresh_ui_geometry(&document, true);
            }
            if command == "select_track" {
                let id = input["trackId"].as_str().ok_or("trackId missing")?;
                track_exists(session, id)?;
                session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .select_track(id);
            } else {
                let id = input["clipId"].as_str().map(str::to_owned);
                let mut timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                if let Some(id) = &id {
                    if !timeline.clips.iter().any(|clip| &clip.id == id) {
                        return Err("unknown host clip".into());
                    }
                }
                timeline.select_clip(id);
            }
            // Only authorized clips switch the source curve; unready placeholders never read the
            // local original file.
            let authorized = {
                let timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                timeline.selected_clip_id.as_ref().is_none_or(|id| {
                    timeline
                        .clips
                        .iter()
                        .any(|clip| &clip.id == id && clip.source_path().is_some())
                })
            };
            if authorized {
                session.select_source_projection()?;
            }
            session.notify_timeline();
            return payload(session, false);
        }
        "get_playback_state" => {
            // Host playback state does not depend on curve loading; Unsupported/Conflict must
            // still allow observing and pausing playback.
            return Ok(session.playback_state());
        }
        // Formant tool window: same payload as the App; audio from host-authorized PCM, shared
        // `formant_cache::analyze_clip_formants_from_interleaved`.
        "analyze_clip_formants" => return value(session.analyze_clip_formants(&input)?),
        // -- Param blocks: read-only / cache commands shaped like the App; re-analysis is routed
        // to the slow lane by `enqueue` (the worker computes, the actor re-checks and commits) --
        "get_clip_syllable_spans" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?;
            let timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let clip = timeline
                .clips
                .iter()
                .find(|clip| clip.id == clip_id)
                .ok_or("clip_not_found")?;
            let take = clip.active_take();
            let source_path = take
                .source_path
                .as_deref()
                .or(clip.source_path().as_deref())
                .unwrap_or_default();
            let digest = crate::editor::session::syllable_source_digest(
                source_path,
                take,
                timeline.frame_period_ms(),
            );
            let window =
                hifishifter_kernel::param_blocks::projection::ClipProjection::from_clip_take(
                    clip, take,
                )
                .audible_source_window();
            let analysis = take
                .syllable_analysis
                .as_ref()
                .filter(|analysis| analysis.is_current_for_window(&digest, window));
            return Ok(syllable_payload(clip_id, &take.id, analysis, window));
        }
        "analyze_clip_syllables" => {
            // Unreachable: `enqueue` reroutes to `EnqueueSyllableAnalysis`; kept so bypassing it
            // fails diagnosably instead of decoding on the actor.
            return Err("analyze_clip_syllables must run on the syllable slow lane".into());
        }
        "get_param_block_view" => {
            return session.param_block_view_payload(
                input["rootTrackId"].as_str().ok_or("rootTrackId missing")?,
            );
        }
        "set_param_block_edits" => {
            let root = input["rootTrackId"].as_str().ok_or("rootTrackId missing")?;
            let expected = input["expectedEditRevision"]
                .as_u64()
                .ok_or("expectedEditRevision missing")?;
            return session.set_param_block_edits(
                root,
                expected,
                args(input["edits"].clone())?,
                input["checkpoint"].as_bool().unwrap_or(true),
                input
                    .get("curvePatches")
                    .map(|value| args(value.clone()))
                    .transpose()?
                    .unwrap_or_default(),
                input["expectedCurveRevision"].as_u64(),
                input["expectedGeometryRevision"].as_u64(),
                input["expectedGeometrySignature"].as_str(),
            );
        }
        "restore_game_param_blocks" => {
            let root = input["rootTrackId"].as_str().ok_or("rootTrackId missing")?;
            // The frontend sends `ranges` (same contract as the App); the single-range field is
            // kept only for old callers.
            let ranges: Vec<(u32, u32)> = if let Some(items) = input["ranges"].as_array() {
                items
                    .iter()
                    .map(|item| {
                        let start = item["startFrame"]
                            .as_u64()
                            .ok_or("ranges.startFrame missing")?
                            as u32;
                        let count = item["frameCount"]
                            .as_u64()
                            .ok_or("ranges.frameCount missing")?
                            as u32;
                        Ok((start, start.saturating_add(count)))
                    })
                    .collect::<Result<Vec<_>, String>>()?
            } else {
                let start = input["startFrame"]
                    .as_u64()
                    .ok_or("startFrame or ranges missing")? as u32;
                let end = input["endFrameExclusive"]
                    .as_u64()
                    .ok_or("endFrameExclusive or ranges missing")? as u32;
                vec![(start, end)]
            };
            return session.restore_game_param_block_ranges(
                root,
                &ranges,
                input["checkpoint"].as_bool().unwrap_or(true),
            );
        }
        "plugin_refresh" => {
            session.ensure_loaded(input["force"].as_bool().unwrap_or(false))?;
            return payload(session, false);
        }
        // The locale is stored in the frontend prefs shared with the standalone App (it used to
        // be echoed back without effect).
        "set_ui_locale" => {
            let locale = input["locale"].as_str().ok_or("locale missing")?;
            if locale.len() > 32 {
                return Err("locale too long".into());
            }
            return Ok(json!({"ok":true,"locale":crate::settings_store::set_locale(locale)}));
        }
        "consume_startup_project_path" => return Ok(Value::Null),
        "get_processor_params" => {
            return value(
                hifishifter_kernel::editor::capabilities::get_processor_params(
                    input["algo"].as_str().ok_or("algo missing")?.into(),
                ),
            )
        }
        "transliterate" => {
            let texts: Vec<String> = args(input["texts"].clone())?;
            if texts.len() > 5000 || texts.iter().map(String::len).sum::<usize>() > 1024 * 1024 {
                return Err("text index budget exceeded".into());
            }
            let options: hifishifter_kernel::search::SearchOptions = if input["options"].is_null() {
                Default::default()
            } else {
                args(input["options"].clone())?
            };
            return value(hifishifter_kernel::search::transliterate_batch(
                &texts, &options,
            ));
        }
        "read_system_clipboard_object" => {
            // A probe for "is one of our objects on the clipboard": another process briefly
            // holding it is normal, so unreadable means "none", not an invoke failure.
            return Ok(match hifishifter_clipboard::peek_bytes() {
                Some(bytes) => match String::from_utf8(bytes) {
                    Ok(payload) => json!({"ok":true,"available":true,"payload":payload}),
                    Err(_) => json!({"ok":true,"available":false}),
                },
                None => json!({"ok":true,"available":false}),
            });
        }
        // Plain-text clipboard: shares the structured implementation with the UI-thread fast path.
        "write_clipboard_text" => return Ok(startup_clipboard_text(&input)),
        "write_system_clipboard_object" => {
            let payload = input["payload"]
                .as_str()
                .ok_or("clipboard payload required")?;
            if payload.len() > 8 * 1024 * 1024 {
                return Err("parameter clipboard budget exceeded".into());
            }
            let decoded: Value = args(serde_json::from_str(payload).map_err(|e| e.to_string())?)?;
            if decoded["kind"] != "param" {
                return Err("timeline clipboard geometry is controlled by host".into());
            }
            hifishifter_clipboard::write_bytes(
                payload.as_bytes(),
                input["textSummary"]
                    .as_str()
                    .unwrap_or("HiFiShifter parameter data copied."),
            )?;
            return Ok(json!({"ok":true}));
        }
        "clipboard_kind" => {
            // As in `read_system_clipboard_object`: an unreadable probe means "none".
            let kind = hifishifter_clipboard::peek_bytes()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|payload| crate::host::clipboard::clipboard_kind(&payload));
            return Ok(json!({"ok":true,"kind":kind}));
        }
        // -- MIDI import, first two steps: parsing never touches the timeline, so it runs before
        // `ensure_loaded` (the dialog must list tracks even when the host is not ready) --
        "get_midi_tracks" => {
            let path = input["midiPath"].as_str().unwrap_or_default().to_owned();
            let guid = input["clipboardGuid"].as_str().map(str::to_owned);
            if guid.as_deref().unwrap_or_default().is_empty() {
                midi_input_path(&path)?;
            }
            return Ok(hifishifter_kernel::editor::midi_import::get_midi_tracks(
                session, path, guid,
            ));
        }
        "read_midi_clipboard_to_memory" => {
            return Ok(
                hifishifter_kernel::editor::midi_import::read_midi_clipboard_to_memory(
                    session,
                    hifishifter_clipboard::read_standard_midi_file(),
                ),
            );
        }
        "emit_ui_event" => {
            let event = input["event"].as_str().ok_or("event missing")?;
            session.emit(event, input["payload"].clone());
            return Ok(Value::Null);
        }
        // -- Read-only status / capability probes: they bypass ensure_loaded (behind the load
        // gate every poll during host preparation would log an error). vslib is closed source
        // and not shipped (see `hifishifter-plugin/Cargo.toml`): report "not built in + why" --
        "get_vslib_status" => {
            return Ok(json!({
                "compiled": false,
                "available": false,
                "version": serde_json::Value::Null,
                "error": "vslib is not bundled with the plug-in",
            }))
        }
        // Inference devices: the plugin shares settings and kernel with the App. None of the
        // three readouts initializes ORT (read-only snapshot / pure enumeration queries).
        "get_onnx_status" => {
            let compiled = hifishifter_kernel::nsf_hifigan_onnx::compiled();
            return Ok(json!({
                "compiled": compiled,
                "available": compiled && hifishifter_kernel::nsf_hifigan_onnx::is_available(),
                "error": hifishifter_kernel::nsf_hifigan_onnx::model_load_error(),
                "epChoice": hifishifter_kernel::nsf_hifigan_onnx::ep_choice(),
            }));
        }
        // Long-analysis progress for polling (events may fire before the window mounts);
        // `null` = nothing to report.
        "get_pitch_analysis_progress" => return Ok(
            match hifishifter_kernel::pitch_analysis::batch_progress::get_clip_pitch_batch_progress(
            ) {
                Some(batch) => json!({
                    "rootTrackId": "",
                    "progress": batch.progress,
                    "currentClipName": batch.current_clip_name,
                    "completedClips": batch.completed_clips,
                    "totalClips": batch.total_clips,
                }),
                None => Value::Null,
            },
        ),
        "cancel_clip_syllable_analysis" => {
            // Layer closed / root switched: stop in-flight GAME inference at its next checkpoint.
            hifishifter_kernel::pitch_analysis::cancel_syllable_analysis();
            return Ok(json!({"ok": true}));
        }
        "get_syllable_analysis_progress" => {
            return Ok(
                hifishifter_kernel::pitch_analysis::syllable_analysis_progress()
                    .map(|progress| serde_json::to_value(progress).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            )
        }
        "cancel_pitch_midi_export" => {
            hifishifter_kernel::pitch_midi_export::cancel_pitch_midi_export();
            return Ok(json!({"ok": true}));
        }
        "get_pitch_midi_export_progress" => {
            return value(hifishifter_kernel::pitch_midi_export::get_pitch_midi_export_progress())
        }
        // Process-level / read-only probes: before the load gate (what mode / which inference
        // devices; independent of timeline readiness).
        "get_surface_profile" => return Ok(plugin_surface_profile()),
        // The plugin has no host window insets: semantically 0.
        "get_surface_insets" => return Ok(json!({"top": 0, "right": 0, "bottom": 0, "left": 0})),
        "get_dml_adapters" => {
            return value(hifishifter_kernel::dml_adapters::enumerate_dml_adapters())
        }
        _ => {}
    }
    if let Err(error) = session.ensure_loaded(false) {
        if matches!(command, "get_timeline_state" | "get_timeline_state_lite") {
            if session.is_loaded() || session.source_files_pending() {
                return payload(session, command == "get_timeline_state_lite");
            }
            if let Some(document) = session.document() {
                if !document.ui_tracks_snapshot().is_empty() {
                    {
                        let mut timeline = session
                            .timeline
                            .lock_or_recover_ranked(sync::LockRank::Timeline);
                        document.present_host_inventory(&mut timeline, &session.namespace);
                        // Same invariant as `ensure_loaded`: re-project host facts after the
                        // manifest, or reversed windows would be mirrored again here.
                        document.project_host_take_facts_locked(&mut timeline);
                    }
                    session.publish_host_tracks();
                    return payload(session, command == "get_timeline_state_lite");
                }
            }
        }
        let inventory_command = matches!(
            command,
            "get_param_frames"
                | "set_param_frames"
                | "restore_param_frames"
                | "set_static_param"
                | "get_static_param"
                | "set_track_state"
                | "select_clip"
                | "select_track"
                | "history_step"
                | "history_seek"
        );
        // "Not ready" is a state, not an error: the two param-read commands return a retryable
        // neutral value (frontend retries after `retryAfterMs`). Writes must still fail.
        match command {
            "get_param_frames" => return Ok(neutral_param_frames(&input)),
            "get_static_param" => return Ok(neutral_static_param(&input)),
            _ => {}
        }
        if !session.source_files_pending() || !inventory_command {
            return Err(error);
        }
    }
    match command {
        "get_timeline_state" => payload(session, false),
        "move_track" => {
            let request: PrivateTrackMove = args(input)?;
            session.move_private_track(
                &request.track_id,
                request.target_index,
                request.parent_track_id,
            )?;
            after_write(session, json!({"ok":true}))?;
            payload(session, true)
        }
        // Project-level stretch overrides: the real effect comes from the process-level config
        // (`update_project_stretch_overrides`), not only `ProjectState`.
        "set_project_stretch_settings" => {
            let algorithm: Option<hifishifter_kernel::time_stretch::UserStretchAlgorithm> =
                serde_json::from_value(input["stretchAlgorithmOverride"].clone())
                    .map_err(|_| "invalid stretch algorithm override".to_string())?;
            let hifigan: Option<bool> =
                serde_json::from_value(input["hifiganMelStretchOverride"].clone())
                    .map_err(|_| "invalid hifigan mel stretch override".to_string())?;
            {
                let mut project = session.project.lock_or_recover();
                project.stretch_algorithm_override = algorithm;
                project.hifigan_mel_stretch_override = hifigan;
            }
            hifishifter_kernel::time_stretch::update_project_stretch_overrides(algorithm, hifigan);
            after_write(session, json!({"ok":true}))?;
            payload(session, true)
        }
        // Project base scale (REAPER has no project key signature); persisted to `UiSettings`
        // because `ProjectState` is per-ARA-document and never written.
        "set_project_base_scale" => {
            let requested = input["baseScale"].as_str().unwrap_or_default();
            let scale = hifishifter_kernel::state::model::normalize_scale_key(requested);
            {
                let mut project = session.project.lock_or_recover();
                project.base_scale = scale.clone();
                project.use_custom_scale = false;
            }
            crate::settings_store::save_settings_patch(&json!({
                "pluginMusicalContext": {
                    "baseScale": scale,
                    "useCustomScale": false,
                }
            }))?;
            after_musical_context_write(session);
            after_write(session, json!({"ok":true}))?;
            payload(session, true)
        }
        "set_project_custom_scale" => {
            let custom: hifishifter_kernel::project::CustomScale =
                serde_json::from_value(input["customScale"].clone())
                    .map_err(|_| "invalid custom scale".to_string())?;
            let normalized = custom.normalized();
            {
                let mut project = session.project.lock_or_recover();
                project.custom_scale = Some(normalized.clone());
                project.use_custom_scale = true;
            }
            crate::settings_store::save_settings_patch(&json!({
                "pluginMusicalContext": {
                    "useCustomScale": true,
                    "customScale": normalized,
                }
            }))?;
            after_musical_context_write(session);
            after_write(session, json!({"ok":true}))?;
            payload(session, true)
        }
        // Tempo map: the scale axis only (BPM / time signature are host authority). Persisted
        // only, never written to the derived `session.timeline` (see
        // `DocumentSession::project_plugin_musical_context_locked`).
        "set_timeline_tempo_map" => {
            // Frontend shape is `{ tempoMap: [...] | null }`; a bare array / null is accepted too.
            let raw = match input {
                Value::Object(_) => input.get("tempoMap").cloned().unwrap_or(Value::Null),
                other => other,
            };
            let points: Vec<hifishifter_kernel::models::TempoPointPayload> = match raw {
                Value::Null => Vec::new(),
                value => serde_json::from_value(value)
                    .map_err(|_| "invalid tempo map payload".to_string())?,
            };
            let (host_bpm, host_numerator, host_denominator) = {
                let timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let project = session.project.lock_or_recover();
                (
                    timeline.bpm,
                    project.beats_per_bar,
                    project.time_signature_denominator,
                )
            };
            // Host-authority fields follow the host (coerce, do not reject, or the user's scale
            // edit rolls back too); differences are logged.
            let coerced = points.iter().any(|point| {
                (point.bpm - host_bpm).abs() > 1e-6
                    || point
                        .numerator
                        .is_some_and(|numerator| numerator != host_numerator)
                    || point
                        .denominator
                        .is_some_and(|denominator| denominator != host_denominator)
            });
            if coerced {
                crate::log_line(&format!(
                    "[ara] tempo map: host-authoritative BPM/time signature override \
                     (payload carried a value differing from host {host_bpm}/{host_numerator}\
                     /{host_denominator}); the plugin stores the scale axis only"
                ));
            }
            let scale_points: Vec<hifishifter_kernel::state::PluginScalePoint> = points
                .iter()
                .filter_map(|point| {
                    let scale = point.scale.as_ref()?;
                    Some(hifishifter_kernel::state::PluginScalePoint {
                        position_sec: point.position_sec,
                        key: scale.key.clone(),
                        name: scale.name.clone(),
                        notes: scale.notes.clone(),
                    })
                })
                .collect();
            // Idempotent: unchanged content is not written and triggers no reload.
            let current = crate::settings_store::settings()
                .plugin_musical_context
                .scale_points;
            if current != scale_points {
                crate::settings_store::save_settings_patch(&json!({
                    "pluginMusicalContext": { "scalePoints": scale_points }
                }))?;
                after_musical_context_write(session);
                after_write(session, json!({"ok":true}))?;
            }
            payload(session, true)
        }
        "get_timeline_state_lite" => payload(session, true),
        "get_project_meta" => Ok(payload(session, true)?["project"].clone()),
        "get_gpu_devices" => value(hifishifter_kernel::gpu_info::enumerate_gpus()),
        // Notebook body: stored in the plugin data dir (`editor/notebook.rs`), not an undo step.
        "set_project_notes" => {
            let markdown = input["notesMarkdown"].as_str().unwrap_or_default();
            super::notebook::store().set_notes(markdown)?;
            session.project.lock_or_recover().notes_markdown = markdown.to_owned();
            payload(session, true)
        }
        "seal_project_notes_history" => Ok(super::notebook::seal_notes_history()),
        "notebook_put_asset" => {
            let result = super::notebook::store().put_asset(
                input["assetId"].as_str().unwrap_or_default(),
                input["kind"].as_str().unwrap_or("image"),
                input["ext"].as_str().unwrap_or("bin"),
                input["mime"].as_str(),
                input["dataBase64"].as_str().unwrap_or_default(),
                input.get("meta").cloned().filter(|v| !v.is_null()),
            )?;
            Ok(result)
        }
        "notebook_read_asset" => {
            Ok(super::notebook::store().read_asset(input["assetId"].as_str().unwrap_or_default()))
        }
        "notebook_list_assets" => Ok(super::notebook::store().list_assets()),
        "notebook_remove_asset" => Ok(
            super::notebook::store().remove_asset(input["assetId"].as_str().unwrap_or_default())
        ),
        "notebook_prune_assets" => Ok(super::notebook::store().prune_assets()),
        // Pure file read: no project state, no host needed.
        "notebook_read_file_base64" => Ok(super::notebook::read_file_base64(
            input["path"].as_str().unwrap_or_default(),
            input["maxBytes"].as_u64(),
        )),
        "notebook_read_clipboard_image" => Ok(super::notebook::read_clipboard_image()),
        // Notebook "staged clipboard payload": the JSON the plugin itself wrote to the clipboard
        // (not the App's `ProjectFragment`); `encoding` stays `fragment`.
        "notebook_read_clipboard_payload" => {
            let Some(bytes) = hifishifter_clipboard::read_bytes()? else {
                return Ok(json!({"ok":true,"available":false}));
            };
            if bytes.is_empty() {
                return Ok(json!({"ok":true,"available":false}));
            }
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                return Ok(json!({"ok":true,"available":false}));
            };
            let Some(kind) = crate::host::clipboard::clipboard_kind(&value) else {
                return Ok(json!({"ok":true,"available":false}));
            };
            let (summary, ext, encoding) = if kind == "param" {
                // Param line payload: v2 is `segments`, v1 a single `values`; both must draw.
                let segments: Vec<&Value> = match value["segments"].as_array() {
                    Some(list) => list.iter().collect(),
                    None if value.get("values").is_some() => vec![&value],
                    None => Vec::new(),
                };
                let mut total = 0usize;
                let mut collected: Vec<f64> = Vec::new();
                for segment in segments {
                    if let Some(values) = segment["values"].as_array() {
                        total += values.len();
                        collected.extend(values.iter().map(|v| v.as_f64().unwrap_or(0.)));
                    }
                }
                // Downsample to <= 200 points as in the App: the mini curve needs no full
                // precision and tens of thousands of frames would just bloat IPC.
                let step = (collected.len() / 200).max(1);
                let sparkline: Vec<f64> = collected.iter().step_by(step).copied().collect();
                (
                    json!({"clipKind":"param","clipCount":0,"trackCount":0,
                        "sourceProject":Value::Null,"durationSec":0.0,"preview":[],
                        "param":{"param":value["param"].as_str().unwrap_or(""),
                            "framePeriodMs":value["framePeriodMs"].as_f64().unwrap_or(0.),
                            "frameCount":total,"sparkline":sparkline}}),
                    "hsp",
                    "param",
                )
            } else {
                let empty = Vec::new();
                let items = value["items"].as_array().unwrap_or(&empty);
                let tracks = value["tracks"].as_array().unwrap_or(&empty);
                let origin = value["origin_sec"].as_f64().unwrap_or(0.);
                let mut end = origin;
                let mut rows = Vec::new();
                for item in items {
                    let before = &item["before"];
                    let start = before["start_sec"].as_f64().unwrap_or(origin);
                    let length = before["length_sec"].as_f64().unwrap_or(0.);
                    end = end.max(start + length);
                    let slot = item["track"].as_u64().unwrap_or(0) as usize;
                    rows.push(json!({
                        "trackId":slot.to_string(),
                        "trackName":tracks.get(slot).and_then(|t|t["name"].as_str()).unwrap_or(""),
                        "name":before["name"].as_str().unwrap_or(""),
                        "startSec":start,"lengthSec":length,
                    }));
                }
                (
                    json!({"clipKind":"clips","clipCount":items.len(),"trackCount":tracks.len(),
                        "sourceProject":Value::Null,"durationSec":(end-origin).max(0.0),
                        "preview":rows}),
                    "hsf",
                    "fragment",
                )
            };
            Ok(
                json!({"ok":true,"available":true,"kind":kind,"encoding":encoding,
                "ext":ext,"mime":"application/json","byteLen":bytes.len(),
                "base64":base64::engine::general_purpose::STANDARD.encode(&bytes),
                "summary":summary}),
            )
        }
        // Writes the staged payload back to the system clipboard unchanged. The format must be
        // validated, since the paste chain decodes these bytes afterwards.
        "notebook_write_clipboard_payload" => {
            let encoded = input["payloadBase64"]
                .as_str()
                .ok_or("clipboard payload required")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| "clipboard payload is not valid base64".to_string())?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err("clipboard payload budget exceeded".into());
            }
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| "clipboard payload is not native HiFiShifter data".to_string())?;
            if crate::host::clipboard::clipboard_kind(&value).is_none() {
                return Err("clipboard payload is not native HiFiShifter data".into());
            }
            hifishifter_clipboard::write_bytes(
                &bytes,
                input["textSummary"]
                    .as_str()
                    .unwrap_or("HiFiShifter data restored."),
            )?;
            Ok(json!({"ok":true}))
        }
        "get_runtime_info" => {
            // Summary only (as the App: `RuntimeInfoPayload.timeline = None`); the whole timeline
            // would couple a status-bar failure to content loading.
            let (_, playing) = session.transport();
            let clip_count = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips
                .len();
            Ok(json!({
                "ok": true,
                "device": "Host / ARA",
                "model_loaded": hifishifter_kernel::world_vocoder::is_available(),
                "audio_loaded": clip_count > 0,
                "has_synthesized": session.applied.load(Ordering::Acquire) > 0,
                "is_playing": playing,
                "playback_target": if playing { Some("synthesized") } else { None },
                "gpu_backend": "",
                "clip_count": clip_count,
                "build": hifishifter_kernel::build_info::about_payload(
                    "VST3 / ARA plug-in",
                    env!("CARGO_PKG_VERSION"),
                ),
            }))
        }
        "get_history_state" => Ok(history_state(session)),
        "begin_undo_group" => {
            // Writes inside the group use `checkpoint:false`, so the pre-group authority must be
            // attached here. One gesture pushes exactly one step (labelled via the `_as` variant)
            // and commits at end_undo_group; a repeated begin is out of order and errors.
            session.begin_undo_group(input["label"].as_str().unwrap_or("batch"))?;
            session.emit_history_state();
            payload(session, false)
        }
        "end_undo_group" => {
            session.end_undo_group();
            Ok(json!({"ok":true}))
        }
        "set_transport" => {
            if input["bpm"].is_number() {
                return Err("tempo is controlled by the host".into());
            }
            if let Some(position) = input["playheadSec"].as_f64() {
                if position.is_finite() {
                    session
                        .timeline
                        .lock_or_recover_ranked(sync::LockRank::Timeline)
                        .playhead_sec = position.max(0.);
                }
            }
            payload(session, true)
        }
        // Project timeline settings: only the grid part is accepted; the time signature is host
        // authority and ignored (`render::transport`).
        "set_project_timeline_settings" => {
            let grid = input["gridSize"]
                .as_str()
                .map(hifishifter_kernel::config::TimelineSnapSettings::normalize_grid_size);
            if let Some(grid) = grid {
                session.project.lock_or_recover().grid_size = grid.clone();
                // The grid is HiFiShifter-owned (no host concept), so persist it: per-document
                // `ProjectState` alone resets on project change or restart.
                crate::settings_store::save_settings_patch(&json!({ "gridSize": grid }))?;
            }
            after_write(session, json!({"ok":true}))?;
            payload(session, true)
        }
        // Export the edited pitch curve as MIDI (target from `pick_midi_output_path`). `enqueue`
        // sends it to the slow lane with a frozen timeline; this arm serves direct dispatch only.
        "export_pitch_to_midi" => {
            let request = pitch_midi_export_request_from_args(&input)?;
            let timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone();
            Ok(hifishifter_kernel::midi_export::export_pitch_to_midi(
                &timeline, request,
            ))
        }
        // The export's planning only: reads no audio and runs no FCPE or GAME.
        "preview_pitch_midi_export" => {
            let request = preview_pitch_midi_export_request_from_args(&input)?;
            let timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone();
            value(
                hifishifter_kernel::pitch_midi_export::preview_pitch_midi_export(
                    &timeline,
                    &request.tracks,
                ),
            )
        }
        // Export a MIDI take's **polyphonic** content directly (not flattened to a pitch curve):
        // a pure data transform (notes to .mid) that needs no host write API.
        "export_midi_take" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?.to_owned();
            let output_path = input["outputPath"]
                .as_str()
                .ok_or("outputPath missing")?
                .to_owned();
            let path = std::path::Path::new(&output_path);
            if !path.is_absolute()
                || !path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi")
                    })
            {
                return Err("an absolute .mid output path is required".into());
            }
            if !path.parent().is_some_and(std::path::Path::is_dir) {
                return Err("the output folder does not exist".into());
            }
            let (data, bpm) = {
                let timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let clip = timeline
                    .clips
                    .iter()
                    .find(|clip| clip.id == clip_id)
                    .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
                let data = clip.midi_take().as_ref().ok_or("not_a_midi_take")?.clone();
                (data, timeline.bpm)
            };
            hifishifter_kernel::midi_export::export_midi_take_to_file(&data, path, bpm)?;
            Ok(serde_json::json!({"ok": true, "path": output_path}))
        }
        // -- MIDI import: only "import to pitch curve" is enabled; `import_midi_as_clip` /
        // `replace_midi_clip_data` would create local clips that vanish on the next host sync --
        "import_midi_to_pitch" => {
            let request: hifishifter_kernel::editor::midi_import::ImportMidiToPitchRequest =
                args(input)?;
            if request
                .clipboard_guid
                .as_deref()
                .unwrap_or_default()
                .is_empty()
            {
                midi_input_path(&request.midi_path)?;
            }
            let result =
                hifishifter_kernel::editor::midi_import::import_midi_to_pitch(session, request);
            if result["ok"] == false {
                // Hand failure reasons to the frontend unchanged (`MidiTrackSelectDialog` maps the
                // keys to messages); `Err` would collapse them.
                return Ok(result);
            }
            after_write(session, result)
        }
        // MIDI role / audition are plugin-private (EditState map, reseeded by `EditState::apply`).
        // The full snapshot is read from the session; conflict detection uses the hash that
        // `edit_midi_take` re-reads on the host thread.
        "get_midi_take" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?;
            let take_id = input["takeId"].as_str();
            let timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let mut snapshot = timeline
                .midi_take_snapshot(clip_id, take_id)
                .map_err(|error| error.to_string())?;
            // The plugin fills the capability bit: decided by the read path (`MidiReadPath`), not
            // content; only event-table reads may write controllers back.
            snapshot.expression_round_trip = session.host_midi_read_path(clip_id).map_or(
                hifishifter_kernel::midi_take::ExpressionRoundTrip::Full,
                |path| path.expression_round_trip(),
            );
            Ok(serde_json::json!({"ok": true, "snapshot": snapshot}))
        }
        // "Copy MIDI": encode the snapshot as a Standard MIDI File onto the system clipboard,
        // using the App's encoder (build_midi_take_bytes) so the bytes are identical.
        "copy_midi_take" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?;
            let take_id = input["takeId"].as_str();
            let (bytes, notes) = {
                let timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let snapshot = timeline
                    .midi_take_snapshot(clip_id, take_id)
                    .map_err(|error| error.to_string())?;
                let notes = snapshot.data.notes.len();
                let bytes = hifishifter_kernel::midi_export::build_midi_take_bytes(
                    &snapshot.data,
                    timeline.bpm,
                )
                .map_err(|error| error.to_string())?;
                (bytes, notes)
            };
            match hifishifter_clipboard::write_standard_midi_file(&bytes) {
                Ok(()) => Ok(serde_json::json!({
                    "ok": true,
                    "bytes": bytes.len(),
                    "notes": notes,
                })),
                Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
            }
        }
        // Selection <-> system clipboard SMF round trip (alongside the in-app clipboard).
        "copy_midi_notes" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?;
            let take_id = input["takeId"].as_str();
            let indices: Vec<usize> = input["indices"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_u64().map(|n| n as usize))
                        .collect()
                })
                .unwrap_or_default();
            let (bytes, notes) = {
                let timeline = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let snapshot = timeline
                    .midi_take_snapshot(clip_id, take_id)
                    .map_err(|error| error.to_string())?;
                let notes = indices.len();
                let bytes = hifishifter_kernel::midi_clipboard::selection_to_smf(
                    &snapshot.data,
                    &indices,
                    timeline.bpm,
                )
                .map_err(|error| error.to_string())?;
                (bytes, notes)
            };
            match hifishifter_clipboard::write_standard_midi_file(&bytes) {
                Ok(()) => Ok(serde_json::json!({
                    "ok": true,
                    "bytes": bytes.len(),
                    "notes": notes,
                })),
                Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
            }
        }
        "paste_midi_notes" => {
            let fallback_bpm = input["fallbackBpm"].as_f64().unwrap_or_else(|| {
                session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .bpm
            });
            match hifishifter_clipboard::read_standard_midi_file() {
                Ok(bytes) => match hifishifter_kernel::midi_clipboard::parse_smf_to_take(
                    &bytes,
                    fallback_bpm,
                ) {
                    Ok(data) => Ok(serde_json::json!({"ok": true, "data": data})),
                    Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
                },
                Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
            }
        }
        "read_midi_file_notes" => {
            // Same menu item as the App; shares the parser with clipboard paste.
            let path = input["path"].as_str().ok_or("path missing")?.to_owned();
            let fallback_bpm = input["fallbackBpm"].as_f64().unwrap_or_else(|| {
                session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .bpm
            });
            match std::fs::read(&path) {
                Ok(bytes) => match hifishifter_kernel::midi_clipboard::parse_smf_to_take(
                    &bytes,
                    fallback_bpm,
                ) {
                    Ok(data) => Ok(serde_json::json!({"ok": true, "data": data})),
                    Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
                },
                Err(error) => Ok(serde_json::json!({"ok": false, "error": error.to_string()})),
            }
        }
        "read_midi_file_summary" => {
            // Drag-drop ghost is UI-only; parsing and caching are shared with the App in the core.
            let path = input["path"].as_str().ok_or("path missing")?.to_owned();
            let fallback_bpm = input["fallbackBpm"].as_f64().unwrap_or_else(|| {
                session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .bpm
            });
            match hifishifter_kernel::midi_import::midi_file_summary(
                std::path::Path::new(&path),
                Some(fallback_bpm),
            ) {
                Ok(summary) => Ok(hifishifter_kernel::midi_import::midi_file_summary_payload(
                    summary,
                )),
                Err(error) => Ok(serde_json::json!({"ok": false, "error": error})),
            }
        }
        "set_midi_pitch_source" | "set_midi_preview" => {
            let clip_id = input["clipId"].as_str().ok_or("clipId missing")?.to_owned();
            let take_id = input["takeId"].as_str().map(str::to_owned);
            let enabled = input["enabled"].as_bool().unwrap_or(false);
            let gain_db = input["gainDb"].as_f64().map(|value| value as f32);
            // One request shape: `{ clipId, takeId, update, keepIndices, expectedContentHash }`;
            // deserialize it whole, then go through `PitchSourceUpdate`.
            let pitch_request = (command == "set_midi_pitch_source")
                .then(|| {
                    serde_json::from_value::<hifishifter_kernel::state::MidiPitchSourceRequest>(
                        input.clone(),
                    )
                    .map_err(|error| format!("invalid pitch source request: {error}"))
                })
                .transpose()?;
            let document = session.document();
            let canonical = clip_id
                .strip_prefix(&session.namespace)
                .unwrap_or(&clip_id)
                .to_owned();
            let take_key = {
                let tl = session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let clip = tl.clips.iter().find(|clip| clip.id == clip_id);
                let take = clip.and_then(|clip| {
                    let wanted = take_id.as_deref();
                    clip.takes
                        .iter()
                        .find(|take| wanted.is_none_or(|id| take.id == id))
                });
                take.map(|take| crate::state_channel::midi_take_key(&canonical, &take.id))
            };
            let Some(take_key) = take_key else {
                return Err("MIDI take not found".into());
            };
            let mut tl = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let mutable_id = clip_id.clone();
            if let Some(request) = pitch_request {
                let update = request.into_update();
                tl.set_midi_pitch_source(&mutable_id, take_id.as_deref(), update)
                    .map_err(|error| error.to_string())?;
                let next = tl
                    .clips
                    .iter()
                    .find(|clip| clip.id == mutable_id)
                    .and_then(|clip| {
                        let wanted = take_id.as_deref();
                        clip.takes
                            .iter()
                            .find(|take| wanted.is_none_or(|id| take.id == id))
                    })
                    .and_then(|take| take.midi_take.as_ref())
                    .map(|data| data.pitch_source)
                    .unwrap_or_default();
                if let Some(document) = &document {
                    document
                        .edits
                        .lock_or_recover_ranked(sync::LockRank::Edits)
                        .midi_pitch_sources
                        .insert(take_key.clone(), next);
                }
            } else {
                // Patch semantics: only fields the user touched change; omitted fields (timbre,
                // polyphony, ...) keep their values instead of `MidiPreviewSettings::default()`.
                let patch = hifishifter_kernel::editor::edit_ops::preview_patch_from_wire(
                    enabled,
                    gain_db,
                    input["timbre"].as_str(),
                    input["polyphony"].as_u64(),
                    input["channels"].as_u64().map(|value| value as u16),
                );
                tl.set_midi_preview_patch(&mutable_id, take_id.as_deref(), patch)
                    .map_err(|error| error.to_string())?;
                // EditState stores the whole settings: read back what was just written instead of
                // rebuilding from defaults.
                let preview = {
                    let clip = tl.clips.iter().find(|clip| clip.id == mutable_id);
                    clip.and_then(|clip| {
                        clip.takes
                            .iter()
                            .find(|take| take_id.as_deref().is_none_or(|id| take.id == id))
                            .and_then(|take| take.midi_take.as_ref().map(|data| data.preview))
                    })
                    .unwrap_or_default()
                };
                if let Some(document) = &document {
                    document
                        .edits
                        .lock_or_recover_ranked(sync::LockRank::Edits)
                        .midi_previews
                        .insert(take_key, preview);
                }
            }
            drop(tl);
            session.mark_dirty();
            after_write(session, json!({"ok": true}))
        }
        "get_track_summary" => {
            let timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            Ok(
                json!({"ok":true,"track_id":input["trackId"].as_str().map(str::to_owned).or_else(||timeline.selected_track_id.clone()),
                "waveform_preview":[],"pitch_range":{"min":-24,"max":24}}),
            )
        }
        "get_param_frames" => {
            let a: Frames = args(input)?;
            track_exists(session, &a.track_id)?;
            budget(a.start_frame, a.frame_count as usize)?;
            value(params::get_param_frames(
                session,
                a.track_id,
                a.param,
                a.start_frame,
                a.frame_count,
                a.stride,
                a.binary,
                a.with_sentinel,
            ))
        }
        "set_param_frames" => {
            let a: Frames = args(input)?;
            track_exists(session, &a.track_id)?;
            budget(a.start_frame, a.values.len())?;
            after_write(
                session,
                params::set_param_frames_with_present(
                    session,
                    a.track_id,
                    a.param,
                    a.start_frame,
                    a.values,
                    a.present,
                    a.checkpoint,
                ),
            )
        }
        // VocalShifter file clipboard: not on the slow lane (small in-memory mapping, and the
        // authority write must be on the actor anyway).
        "paste_vocalshifter_clipboard" => {
            super::vocalshifter_paste::paste_vocalshifter_clipboard(session, &input)
        }
        "restore_param_frames" => {
            let a: Frames = args(input)?;
            track_exists(session, &a.track_id)?;
            budget(a.start_frame, a.frame_count as usize)?;
            after_write(
                session,
                params::restore_param_frames(
                    session,
                    a.track_id,
                    a.param,
                    a.start_frame,
                    a.frame_count,
                    a.checkpoint,
                ),
            )
        }
        "get_static_param" => {
            let a: Static = args(input)?;
            track_exists(session, &a.track_id)?;
            value(params::get_static_param(session, a.track_id, a.param))
        }
        "set_static_param" => {
            let a: Static = args(input)?;
            track_exists(session, &a.track_id)?;
            let number = a
                .value
                .filter(|n| n.is_finite())
                .ok_or("finite static parameter required")?;
            after_write(
                session,
                params::set_static_param(session, a.track_id, a.param, number, a.checkpoint),
            )
        }
        "convert_mix_param" => {
            let a: Mix = args(input)?;
            track_exists(session, &a.track_id)?;
            for range in &a.ranges {
                budget(range.start_frame, range.frame_count as usize)?;
            }
            after_write(
                session,
                params::convert_mix_param(session, a.track_id, a.from, a.ranges),
            )
        }
        // "Lock param lines while stretching": called unconditionally by the frontend after every
        // clip stretch (`params.ts`); only changes HFS's own param curves.
        "stretch_track_linked_params" => {
            let a: StretchLinked = args(input)?;
            track_exists(session, &a.track_id)?;
            let _ = a.checkpoint;
            if a.mappings.len() > 4096 {
                return Err("stretch mapping budget exceeded".into());
            }
            // In ARA mode the kernel's geometry transaction (`GeometryOp::Move/Stretch`) already
            // mapped the curves: kept for App / old-frontend compatibility, an explicit no-op here.
            log::info!(
                "[ara] stretch_track_linked_params skipped in ARA mode; the atlas projects \
                 source edits from the host geometry"
            );
            Ok(serde_json::json!({"ok": true, "skipped": "ara-atlas"}))
        }
        "set_track_state" => {
            let object = input.as_object().ok_or("track arguments required")?;
            for (key, value) in object {
                if !matches!(
                    key.as_str(),
                    "trackId"
                        | "muted"
                        | "solo"
                        | "volume"
                        | "composeEnabled"
                        | "pitchAnalysisAlgo"
                ) && !value.is_null()
                {
                    return Err(format!("track property controlled by host: {key}"));
                }
            }
            let patch: TrackPatch = args(input.clone())?;
            // Project deserialization keeps `Unknown` for forward compatibility; a live GUI command
            // must not treat it as an executable algorithm.
            if patch.pitch_analysis_algo.as_ref().is_some_and(|algo| {
                matches!(
                    algo,
                    PitchAnalysisAlgo::Unknown | PitchAnalysisAlgo::VocalShifterVslib
                )
            }) {
                return Err("algorithm unavailable in plugin mode".into());
            }
            let id = patch.track_id.as_str();
            track_exists(session, id)?;
            if patch.volume.is_some_and(|n| {
                !n.is_finite() || !(0.0..=hifishifter_kernel::gain::GAIN_MAX).contains(&n)
            }) {
                return Err("track volume out of range".into());
            }
            let mut timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let mut candidate = timeline.clone();
            let track = candidate.tracks.iter_mut().find(|t| t.id == id).unwrap();
            // Shared with the app (`editor::edit_ops`); the volume range was checked above.
            hifishifter_kernel::editor::edit_ops::TrackMixPatch {
                muted: patch.muted,
                solo: patch.solo,
                volume: patch.volume,
                compose_enabled: patch.compose_enabled,
                pitch_analysis_algo: patch.pitch_analysis_algo,
            }
            .apply(track);
            session.checkpoint_timeline(&timeline, HistoryOp::EditTrack);
            *timeline = candidate;
            session.mark_dirty();
            session.publish_timeline(timeline.clone());
            drop(timeline);
            after_write(session, json!({"ok":true}))?;
            payload(session, false)
        }
        // One history command only: which stack an undo step touches is decided by who owns the
        // step (see the dispatch in `client.rs`), not by the command name.
        "history_step" | "history_seek" => {
            let mut timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let mut recorded = session.history.lock_or_recover();
            // Is the step being left a param gesture? Judge by the **current** position (`next`),
            // not the target.
            let from = recorded.position;
            let (target, intent) = match command {
                // One command, two directions: `delta` is the only source of intent.
                "history_step" => match input["delta"].as_i64() {
                    Some(delta) if delta < 0 => (
                        recorded
                            .position
                            .saturating_sub(delta.unsigned_abs() as usize),
                        HistoryJumpIntent::Undo,
                    ),
                    Some(delta) if delta > 0 => (
                        recorded.position.saturating_add(delta as usize),
                        HistoryJumpIntent::Redo,
                    ),
                    _ => return Err("history step delta must be non-zero".into()),
                },
                _ => (
                    input["position"]
                        .as_u64()
                        .ok_or("history position missing")? as usize,
                    HistoryJumpIntent::Jump,
                ),
            };
            if let Some((next, _, selection)) =
                history::jump(&mut recorded, &timeline, target, intent, None)
            {
                let layout_only = hifishifter_kernel::param_blocks::timeline_equal_except_blocks(
                    &timeline, &next,
                );
                // A param step restores control data only: never write old clip positions / source
                // windows back over the current host geometry. Log the target and its owner.
                let plugin_owned = session.history_position_is_param(from);
                log::info!(
                    "[undo] step delta={} target={} from={from} to={} label={}",
                    target as i64 - from as i64,
                    if plugin_owned { "plugin" } else { "document" },
                    recorded.position,
                    recorded
                        .records
                        .get(target)
                        .and_then(|record| record.label.as_deref())
                        .unwrap_or("-"),
                );
                if plugin_owned {
                    timeline.params_by_root_track = next.params_by_root_track;
                    for track in &mut timeline.tracks {
                        if let Some(old) = next.tracks.iter().find(|old| old.id == track.id) {
                            hifishifter_kernel::editor::edit_ops::TrackMixPatch::from_track(old)
                                .apply(track);
                        }
                    }
                } else {
                    *timeline = next;
                }
                // Param authority is its own history layer: display arrays are no longer replayed
                // as snapshots.
                drop(recorded);
                let timeline_for_publish = timeline.clone();
                drop(timeline);
                let restored_curve = session.restore_authority_step(target);
                // Undo / redo replaced the whole param authority: auto write must rescan the clips
                // it wrote (window unknown, see `note_pitch_edit_of_every_written_clip`).
                if restored_curve == Some(true) {
                    session.note_pitch_edit_of_every_written_clip();
                }
                if !layout_only || restored_curve == Some(true) {
                    session.mark_dirty();
                    session.publish_timeline(timeline_for_publish);
                } else {
                    session.mark_metadata_dirty();
                }
                session.emit_history_state();
                session.notify_timeline();
                let mut payload = payload(session, false)?;
                if let Some(selection) = selection {
                    payload["param_selection_restore"] = json!(selection);
                }
                if let Some(error) = session.error.lock_or_recover().clone() {
                    return Err(error);
                }
                Ok(payload)
            } else {
                drop(recorded);
                drop(timeline);
                payload(session, false)
            }
        }
        "get_waveform_mipmap_binary" => {
            let path = input["sourcePath"].as_str().ok_or("sourcePath missing")?;
            let requested = input["level"].as_u64().unwrap_or(MAX_MIPMAP_LEVEL as u64) as usize;
            // Empty string = not ready yet (see `peaks`): the frontend retries after a 3 s cooldown
            // and never records it as a permanent failure.
            let Some(data) = peaks(session, path)? else {
                return Ok(Value::String(String::new()));
            };
            // Step-down happens in the backend; each binary carries its own `level` /
            // `division_factor` header (see `to_binary_level`): L1 for L0 is only coarser.
            let (level, bytes) =
                mipmap_level_within_budget(requested, |level| data.to_binary_level(level));
            if bytes.len() > MAX_MIPMAP_PAYLOAD {
                // Even the coarsest level does not fit: no suggested level is left. The frontend
                // records this level as a terminal failure instead of retrying forever.
                return Err(format!(
                    "{} level={level} bytes={} limit={MAX_MIPMAP_PAYLOAD} suggested_level={level}",
                    crate::editor::errors::MIPMAP_TOO_LARGE,
                    bytes.len()
                ));
            }
            if level != requested {
                // Leave one rate-limited trace of the step-down ("why is it blurry").
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "waveform.mipmap-degraded",
                    format_args!(
                        "[waveform] level {requested} exceeds the payload budget; serving level {level} instead"
                    ),
                );
            }
            Ok(Value::String(
                base64::engine::general_purpose::STANDARD.encode(bytes),
            ))
        }
        "preload_waveform_mipmap" => {
            peaks(
                session,
                input["sourcePath"].as_str().ok_or("sourcePath missing")?,
            )?;
            Ok(json!({"ok":true}))
        }
        "batch_get_waveform_mipmap" => {
            let paths: Vec<String> = args(input["sourcePaths"].clone())?;
            let levels: Option<Vec<usize>> = args(input["levels"].clone())?;
            if paths.len() > 64 {
                return Err("too many waveform sources".into());
            }
            // Per-source results: each carries `ok` / `pending` / `error`, so one bad source
            // cannot fail the batch. `pending` is transient (retry); `error` is terminal.
            let mut results = Vec::with_capacity(paths.len());
            // Batches are cut by byte budget (shared raw allowance); overflow entries answer
            // `pending: true` plus a suggested retry interval.
            let mut batch_budget = MAX_MIPMAP_PAYLOAD;
            for path in paths {
                let entry = match peaks(session, &path) {
                    Ok(Some(data)) => {
                        let wanted: Vec<usize> = (0..=MAX_MIPMAP_LEVEL)
                            .filter(|level| {
                                levels
                                    .as_ref()
                                    .is_none_or(|l| l.is_empty() || l.contains(level))
                            })
                            .collect();
                        let needed: usize = wanted
                            .iter()
                            .map(|level| data.to_binary_level(*level).len())
                            .sum();
                        if needed > batch_budget {
                            results.push(json!({
                                "path": path,
                                "ok": false,
                                "pending": true,
                                "retryAfterMs": 500,
                                "data": null,
                                "error": null,
                            }));
                            continue;
                        }
                        batch_budget -= needed;
                        let encoded: Vec<_> = (0..=MAX_MIPMAP_LEVEL)
                            .map(|level| {
                                if levels
                                    .as_ref()
                                    .is_none_or(|l| l.is_empty() || l.contains(&level))
                                {
                                    base64::engine::general_purpose::STANDARD
                                        .encode(data.to_binary_level(level))
                                } else {
                                    String::new()
                                }
                            })
                            .collect();
                        json!({
                            "path": path,
                            "ok": true,
                            "pending": false,
                            "data": encoded,
                            "error": null,
                        })
                    }
                    // Not ready: `ok=false`, `pending=true`, empty `error`.
                    Ok(None) => json!({
                        "path": path,
                        "ok": false,
                        "pending": true,
                        "data": null,
                        "error": null,
                    }),
                    // Hard error: recorded on this entry only; `pending=false` tells the frontend
                    // not to retry.
                    Err(error) => json!({
                        "path": path,
                        "ok": false,
                        "pending": false,
                        "data": null,
                        "error": error,
                    }),
                };
                results.push(entry);
            }
            Ok(Value::Array(results))
        }
        "get_root_mix_waveform_peaks_segment" | "get_track_mix_waveform_peaks_segment" => {
            let a: Segment = args(input)?;
            track_exists(session, &a.track_id)?;
            if !a.start_sec.is_finite() || !a.duration_sec.is_finite() || a.duration_sec <= 0. {
                return Err("invalid waveform range".into());
            }
            if a.duration_sec * 48000.0 * 2.0 * 4.0 > 64.0 * 1024.0 * 1024.0 {
                return Err("waveform mix buffer budget exceeded".into());
            }
            if command == "get_root_mix_waveform_peaks_segment" {
                value(waveform::get_root_mix_waveform_peaks_segment(
                    session,
                    a.track_id,
                    a.start_sec,
                    a.duration_sec,
                    a.columns,
                ))
            } else {
                value(waveform::get_track_mix_waveform_peaks_segment(
                    session,
                    a.track_id,
                    a.start_sec,
                    a.duration_sec,
                    a.columns,
                ))
            }
        }
        // -- Export audio to file: ARA has no role restriction on audio reads
        // (`ARAInterface.h:1784-1789`) and the PCM is in `RenderInput::sources`, so ARA-only
        // hosts support it --
        "export_audio_advanced" => export_audio_to_file(session, &args(input)?),
        // Plug-in MCP render/export: freeze a snapshot on the actor thread and
        // build MIDI bytes here; the Hub renders/publishes off-thread.
        "mcp_capture_render_snapshot" => crate::mcp::render::capture_snapshot(session),
        "mcp_build_midi_export" => mcp_build_midi_export(session, &input),
        // Conflict preflight: resolves the target path only; the frontend asks "overwrite?".
        "preview_export_audio_plan" => preview_export_audio_plan(&args(input)?),
        "cancel_export_audio" => {
            let active = EXPORT_CANCEL
                .lock_or_recover()
                .as_ref()
                .map(|flag| {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                })
                .is_some();
            Ok(serde_json::json!({"ok": true, "active": active}))
        }
        // Export dialog defaults. The plugin has no project file, so the output directory is the
        // first user-authorized directory (else the home directory).
        "get_export_audio_defaults" => {
            let dir = session
                .browser_roots
                .lock_or_recover()
                .first()
                .map(|path| path.to_string_lossy().to_string())
                .or_else(|| {
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .map(|home| std::path::PathBuf::from(home).to_string_lossy().to_string())
                })
                .unwrap_or_default();
            Ok(serde_json::json!({
                "ok": true,
                "projectName": "export",
                "documentsDir": dir,
                "projectOutputDir": dir,
                "projectFileName": "export",
                "separatedOutputDir": dir,
                "separatedFileName": "export",
                "sampleRate": 44100,
                "bitDepth": 32,
                "format": "wav",
                "encoder": hifishifter_kernel::encode::OutputSpec::wav_32f(),
            }))
        }
        // -- Group B: commands needing no host API (read PCM only, write only plugin state or
        // user-chosen files) --
        "get_clip_linked_params" => {
            // `extract_*` takes `&mut self` for borrowing convenience but does not change the
            // timeline: call it on a clone.
            let mut timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone();
            match timeline.extract_clip_linked_params(input["clipId"].as_str().unwrap_or_default())
            {
                Some(linked) => Ok(json!({"ok": true, "linkedParams": linked})),
                None => Ok(json!({"ok": false, "error": "clip_not_found"})),
            }
        }
        "apply_clip_linked_params" => {
            let clip_id = input["clipId"].as_str().unwrap_or_default().to_owned();
            let linked: hifishifter_kernel::state::LinkedParamCurvesPayload =
                args(input.get("linkedParams").cloned().unwrap_or(Value::Null))?;
            let mut timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            session.checkpoint_timeline(&timeline, HistoryOp::ApplyLinkedParams);
            let mut candidate = timeline.clone();
            candidate.apply_linked_params_to_clip(&clip_id, &linked);
            *timeline = candidate;
            session.mark_dirty();
            session.publish_timeline(timeline.clone());
            drop(timeline);
            after_write(session, json!({"ok": true}))?;
            payload(session, false)
        }
        // Pitch reference: both only change params, never host geometry.
        "convert_clips_to_pitch_reference" | "update_pitch_reference" => {
            let clip_ids: Vec<String> = serde_json::from_value(input["clipIds"].clone())
                .map_err(|_| "invalid clip id list".to_string())?;
            let mut timeline = session
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            session.checkpoint_timeline(&timeline, HistoryOp::PitchReference);
            let mut candidate = timeline.clone();
            if command == "convert_clips_to_pitch_reference" {
                pitch_reference::convert_clips_to_pitch_reference(&mut candidate, &clip_ids);
            } else {
                candidate.update_pitch_reference_from_track_params(&clip_ids);
            }
            *timeline = candidate;
            session.mark_dirty();
            session.publish_timeline(timeline.clone());
            drop(timeline);
            after_write(session, json!({"ok": true}))?;
            payload(session, false)
        }
        // Cache clearing: the plugin has no cross-session render / waveform cache, so this is an
        // explicit success no-op rather than "command missing" (the frontend keeps one menu path).
        "clear_render_cache" | "clear_waveform_cache" => {
            Ok(json!({"ok": true, "cleared": 0, "detail": "the plugin keeps no persistent cache"}))
        }
        // Quick export of selected clips: shares the `export_audio_advanced` render and encode
        // path; the range is the selected clips' union and the target is `outputDir` + `fileName`.
        "quick_export_selected_clips" => quick_export_selected_clips(session, &args(input)?),
        // The param editor's clip pitch reference line (the App's satellite window lazily fetches
        // it with the same command).
        "get_clip_pitch_data" => clip_pitch_data(session, &input),
        // REAPER take pitch <-> param line (one-shot conversion; both directions copy).
        "import_host_take_pitch" => import_host_take_pitch(session, &input),
        "export_host_take_pitch" => export_host_take_pitch(session, &input),
        // Save the synthesized result: the plugin's render output is the result, so it shares the
        // project export path.
        "save_synthesized" => {
            let path = input["outputPath"].as_str().unwrap_or_default().to_owned();
            export_audio_to_file(
                session,
                &json!({"mode": "project", "projectOutputPath": path}),
            )
        }
        _ => Err(format!("Command unavailable in plug-in mode: {command}")),
    }
}

#[cfg(test)]
mod status_probe_tests {
    use super::*;

    /// Regression: read-only status probes answer during the load window; with the session closed
    /// they must still answer, which proves they sit before the load gate.
    #[test]
    fn status_probes_answer_before_the_load_gate() {
        let (model, owner, _identity) = crate::test_support::fixture();
        let editor = owner.editor_session().unwrap();
        editor.close();
        for command in [
            "get_vslib_status",
            "get_onnx_status",
            "get_pitch_analysis_progress",
            "get_syllable_analysis_progress",
            "get_pitch_midi_export_progress",
            "cancel_pitch_midi_export",
        ] {
            let result = dispatch(&editor, command, Value::Null);
            assert!(
                result.is_ok(),
                "{command} 必须在加载闸之前作答（只读探针与时间线是否就绪无关）：{result:?}"
            );
        }
        // Order check: answering only shows they do not touch the session; what must be pinned is
        // that they come before the load gate.
        let source = include_str!("commands.rs");
        let gate = source
            .find("if let Err(error) = session.ensure_loaded(false)")
            .expect("加载闸必须存在于本文件");
        for command in [
            "get_vslib_status",
            "get_onnx_status",
            "get_pitch_analysis_progress",
            "get_syllable_analysis_progress",
            "get_pitch_midi_export_progress",
            "cancel_pitch_midi_export",
        ] {
            let at = source
                .find(&format!("\"{command}\" =>"))
                .unwrap_or_else(|| panic!("{command} 的匹配臂必须存在"));
            assert!(
                at < gate,
                "{command} 必须排在加载闸之前：排在闸后会在素材准备期间每次轮询都报错"
            );
        }
        drop(model);
    }
}

#[cfg(test)]
mod pitch_bridge_tests;

#[cfg(test)]
mod clip_pitch_tests;
