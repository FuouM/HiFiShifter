// Shared helpers for the command layer.
use crate::state::AppState;
use hifishifter_kernel::sync::MutexExt;
use serde::Serialize;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlaybackRenderingStateEvent {
    pub(crate) active: bool,
    pub(crate) progress: Option<f64>,
    pub(crate) target: Option<String>,
    /// Identifier of this render pass. Progress is monotonic within a pass but may restart
    /// across passes; the frontend treats a changed `pass` as a legitimate restart.
    pub(crate) pass: Option<u64>,
}

/// Whitelisted user-action breadcrumbs: log only the action type, never project content or
/// full paths. Info level, at most a few dozen per session.
pub(crate) fn breadcrumb(command: &str) {
    const BREADCRUMBS: &[&str] = &[
        "open_project_dialog",
        "save_project",
        "save_project_as",
        "import_audio_dialog",
        "import_audio_advanced",
        "export_audio_advanced",
        "start_background_render",
        "cancel_background_render",
        "export_diagnostics",
        "start_recording",
        "stop_recording",
        "clear_waveform_cache",
        "set_ui_locale",
        "set_log_settings",
    ];
    if BREADCRUMBS.contains(&command) {
        log::info!("[ui] action={command}");
    }
}

pub(crate) fn guard_command<T>(name: &str, fallback: T, f: impl FnOnce() -> T) -> T {
    breadcrumb(name);
    // Record which command the main thread is running (`guard_command` is the single entry
    // of all sync commands). `leave_command` must also run on the panic path, or the
    // "current command" sticks on a finished one and later hangs are misattributed.
    crate::diagnostics::main_thread_beat::enter_command(name);
    let excluded_before = crate::diagnostics::main_thread_beat::external_wait_nanos();
    let started = std::time::Instant::now();
    let result = catch_unwind(AssertUnwindSafe(f));
    let measured = started.elapsed();
    crate::diagnostics::main_thread_beat::leave_command();
    // Exclude modal-dialog waits: waiting for the user to pick a file is not "main thread
    // busy". `ExternalWaitScope` books it in a thread-local ledger; only the delta is subtracted.
    let excluded =
        crate::diagnostics::main_thread_beat::external_wait_nanos().saturating_sub(excluded_before);
    let elapsed = measured.saturating_sub(std::time::Duration::from_nanos(excluded));
    crate::diagnostics::main_thread_beat::note_slow_command(name, elapsed);
    match result {
        Ok(v) => v,
        Err(_) => {
            log::error!("command panicked: {name}");
            fallback
        }
    }
}

/// The "panic failure shape" of a sync command's return type, so wrappers need only one
/// `common::guarded(...)` line (see docs/backend/src-tauri/commands/common.md).
pub(crate) trait PanicFallback: Sized {
    /// Failure shape returned to the frontend after a caught panic in `command`: `ok=false` /
    /// empty collection / error reason. Most shapes ignore the name; the JSON, timeline-payload
    /// and `Result` shapes put "panic in command: <name>" in their error, as the hand-written
    /// fallbacks did.
    fn panic_fallback(command: &str) -> Self;
}

/// Unified panic guard for sync commands: `common::guarded("command name", || body)`.
///
/// Every new sync command must be wired through this guard, and every new return type must
/// implement `PanicFallback`. (`process_audio` runs via `spawn_blocking`, contained by the
/// task boundary.)
pub(crate) fn guarded<T: PanicFallback>(name: &str, f: impl FnOnce() -> T) -> T {
    guard_command(name, T::panic_fallback(name), f)
}

mod fallbacks {
    use super::PanicFallback;
    use std::collections::BTreeMap;

    impl PanicFallback for hifishifter_kernel::models::RuntimeInfoPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                device: String::new(),
                model_loaded: false,
                audio_loaded: false,
                has_synthesized: false,
                is_playing: None,
                playback_target: None,
                timeline: None,
                gpu_backend: String::new(),
                build: hifishifter_kernel::build_info::about_payload("", env!("CARGO_PKG_VERSION")),
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::ProjectMetaPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                name: String::new(),
                path: None,
                dirty: false,
                recent: vec![],
                notes_markdown: String::new(),
                base_scale: String::new(),
                use_custom_scale: false,
                custom_scale: None,
                beats_per_bar: 0,
                time_signature_denominator: 0,
                grid_size: String::new(),
                stretch_algorithm_override: None,
                save_undo_history: false,
                hifigan_mel_stretch_override: None,
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::config::AutoBackupSettings {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                save_on_save_enabled: false,
                timed_backup_enabled: false,
                timed_backup_interval_sec: 0,
                timed_backup_path_template: String::new(),
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::config::RecordingSettings {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                source_device: String::new(),
                capture_mode: String::new(),
                loopback_device: String::new(),
                capture_app_id: String::new(),
                capture_app_name: String::new(),
                capture_app_process: String::new(),
                sample_rate: 0,
                bit_depth: 0,
                channels: 0,
                input_gain_db: 0.0,
                monitor_enabled: false,
                monitor_gain_db: 0.0,
                countdown_sec: 0,
                auto_normalize: false,
                auto_stop_at_selection_end: false,
                path_template: String::new(),
            }
        }
    }

    impl PanicFallback for crate::recording::RecordingStatePayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                active: false,
                elapsed_sec: 0.0,
                level: 0.0,
                peak: 0.0,
                start_sec: None,
                output_path: None,
                error: Some("panic in command: get_recording_state".to_string()),
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::CheckSourceFilesChangedPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self { changed: vec![] }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::ParamFramesPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                geometry_signature: None,
                ok: false,
                root_track_id: String::new(),
                param: String::new(),
                frame_period_ms: 0.0,
                start_frame: 0,
                orig: vec![],
                edit: vec![],
                edited: vec![],
                authority_revision: 0,
                baseline_revision: 0,
                geometry_revision: 0,
                binary: None,
                reference_kind: hifishifter_kernel::models::ParamReferenceKind::DefaultValue,
                analysis_pending: None,
                orig_state: None,
                analysis_progress: None,
                pitch_edit_user_modified: None,
                pitch_edit_backend_available: None,
                edit_sentinel: None,
                dyn_orig_key: None,
                truncated: false,
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::StaticParamValuePayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                root_track_id: String::new(),
                param: String::new(),
                value: 0.0,
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::ModelConfigPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                config: hifishifter_kernel::models::ModelConfig {
                    audio_sample_rate: 0,
                    audio_num_mel_bins: 0,
                    hop_size: 0,
                    fmin: 0.0,
                    fmax: 0.0,
                },
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::models::PlaybackStatePayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                is_playing: false,
                waiting_for_render: false,
                target: None,
                base_sec: 0.0,
                position_sec: 0.0,
                duration_sec: 0.0,
            }
        }
    }

    impl PanicFallback for super::super::onnx_status::OnnxStatusPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                compiled: false,
                available: false,
                error: Some("panic in command: get_onnx_status".to_string()),
                ep_choice: String::new(),
            }
        }
    }

    impl PanicFallback for hifishifter_kernel::nsf_hifigan_onnx::OnnxDiagnosticInfo {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                compiled: false,
                available: false,
                error: Some("panic in command: get_onnx_diagnostic".to_string()),
                ep_choice: String::new(),
                active_ep: String::new(),
                onnx_version: None,
                providers: None,
                gpu_diagnostic: None,
            }
        }
    }

    impl PanicFallback for super::super::vslib_status::VslibStatusPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                compiled: false,
                available: false,
                version: None,
                error: Some("panic in command: get_vslib_status".to_string()),
            }
        }
    }

    impl PanicFallback for super::super::synth::ExportAudioDefaultsPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                project_name: String::new(),
                documents_dir: String::new(),
                project_output_dir: String::new(),
                project_file_name: String::new(),
                separated_output_dir: String::new(),
                separated_file_name: String::new(),
                sample_rate: 0,
                bit_depth: 0,
                format: hifishifter_kernel::encode::OutputFormat::default(),
                encoder: hifishifter_kernel::encode::OutputSpec::default(),
            }
        }
    }

    impl PanicFallback for super::super::synth::ExportAudioPlanPayload {
        fn panic_fallback(_command: &str) -> Self {
            Self {
                ok: false,
                mode: super::super::synth::ExportAudioMode::Project,
                targets: vec![],
                existing_paths: vec![],
            }
        }
    }

    impl PanicFallback for Vec<hifishifter_kernel::search::TranslitResult> {
        fn panic_fallback(_command: &str) -> Self {
            vec![]
        }
    }

    impl PanicFallback for Vec<super::super::processor_caps::ParamDescriptorDto> {
        fn panic_fallback(_command: &str) -> Self {
            vec![]
        }
    }

    impl PanicFallback for BTreeMap<String, String> {
        fn panic_fallback(_command: &str) -> Self {
            BTreeMap::new()
        }
    }

    // Name-carrying shapes (the ones the command wrappers used to spell out by hand).
    impl PanicFallback for serde_json::Value {
        fn panic_fallback(command: &str) -> Self {
            serde_json::json!({ "ok": false, "error": format!("panic in command: {command}") })
        }
    }

    impl PanicFallback for hifishifter_kernel::models::TimelineStatePayload {
        fn panic_fallback(command: &str) -> Self {
            super::timeline_error_payload(&format!("panic in command: {command}"))
        }
    }

    impl<T> PanicFallback for Result<T, String> {
        fn panic_fallback(command: &str) -> Self {
            Err(format!("panic in command: {command}"))
        }
    }
}

/// Panic guard for sync Tauri commands (`serde_json::Value` version).
///
/// Required on every sync command: they run **inline** on the WebView IPC thread, and a
/// panic unwinding through the Win32 message loop's `extern "system"` boundary aborts the
/// app (Rust 1.71+). Async commands are contained by tokio's task boundary.
pub(crate) fn guard_json_command(
    name: &str,
    f: impl FnOnce() -> serde_json::Value,
) -> serde_json::Value {
    guard_command(
        name,
        serde_json::json!({"ok": false, "error": format!("panic in command: {name}")}),
        f,
    )
}

/// "Command failed" shape of `TimelineStatePayload` (shared by the panic guard and error
/// paths). The error goes into `missing_files` because the payload has no error field and
/// the frontend already follows that convention (see the midi import `error_payload`).
pub(crate) fn timeline_error_payload(
    error: &str,
) -> hifishifter_kernel::models::TimelineStatePayload {
    hifishifter_kernel::models::TimelineStatePayload {
        ok: false,
        tracks: vec![],
        clips: vec![],
        created_clip_ids: None,
        created_track_ids: None,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: 120.0,
        playhead_sec: 0.0,
        project_sec: None,
        project: None,
        missing_files: Some(vec![error.to_string()]),
        disabled_group_ids: vec![],
        tempo_map: None,
        undo_depth: None,
        redo_depth: None,
        notes_markdown: None,
        param_selection_restore: None,
        // Synthesized payload (error/placeholder): no version, so the frontend never
        // overwrites real state with it.
        revision: None,
        params_revision: None,
        scope_clip_ids: None,
    }
}

/// Panic guard for waveform commands. Currently **has no call site**, so waveform commands
/// lack this containment; kept to expose that gap until it is wired or deleted.
#[allow(
    dead_code,
    reason = "已实现但尚未接线的 panic 守卫；保留以暴露该缺口，见上方说明"
)]
pub(crate) fn guard_waveform_command(
    name: &str,
    f: impl FnOnce() -> super::waveform::WaveformPeaksSegmentPayload,
) -> super::waveform::WaveformPeaksSegmentPayload {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(_) => {
            log::error!("command panicked: {name}");
            super::waveform::WaveformPeaksSegmentPayload {
                ok: false,
                min: vec![],
                max: vec![],
            }
        }
    }
}

pub(crate) fn ok_bool() -> serde_json::Value {
    serde_json::json!({ "ok": true })
}

/// Reveal paths in the system file manager: existing files are **multi-selected**; when
/// all are directories, the first directory is opened. Implemented in `platform::share`;
/// goes through Rust `OpenerExt` (no ACL), see docs/backend/src-tauri/commands/common.md.
pub(crate) fn reveal_paths_in_file_manager(
    app: &tauri::AppHandle,
    paths: Vec<String>,
    empty_error: &str,
) -> serde_json::Value {
    crate::platform::share::reveal_or_announce(app, paths, empty_error)
}

/// Open a path (file or directory) with the system default program. Same ACL reason as
/// [`reveal_paths_in_file_manager`]: must use the Rust-side `OpenerExt`.
pub(crate) fn open_path_with_default_app(app: &tauri::AppHandle, path: &str) -> serde_json::Value {
    use tauri_plugin_opener::OpenerExt;

    let trimmed = path.trim();
    if trimmed.is_empty() {
        return serde_json::json!({ "ok": false, "error": "empty path" });
    }
    match app.opener().open_path(trimmed, None::<&str>) {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(e) => serde_json::json!({
            "ok": false,
            "error": format!("open path failed: {e}"),
        }),
    }
}

pub(crate) fn ensure_temp_dir() -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("hifishifter");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub(crate) fn new_temp_wav_path(prefix: &str) -> Result<PathBuf, String> {
    let dir = ensure_temp_dir().map_err(|e| e.to_string())?;
    Ok(dir.join(format!("{}_{}.wav", prefix, Uuid::new_v4().simple())))
}

pub(crate) fn render_timeline_to_wav(
    state: &AppState,
    output_path: &Path,
    start_sec: f64,
    end_sec: Option<f64>,
) -> Result<hifishifter_kernel::mixdown::MixdownResult, String> {
    let timeline = state.timeline.lock_or_recover().clone();
    hifishifter_kernel::mixdown::render_mixdown_to_file(
        &timeline,
        output_path,
        hifishifter_kernel::mixdown::MixdownOptions {
            sample_rate: 44100,
            start_sec,
            end_sec,
            stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
            apply_pitch_edit: true,
            // Temporary renders are always 32-bit float WAV (internal, ignores export settings).
            output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
            cancel_flag: None,
            progress: None,
            cache_stats: None,
            gain_scope: hifishifter_kernel::gain::GainScope::AppOwned,
        },
    )
}
