//! Diagnostics support commands: log folder access, diagnostics bundle export, frontend
//! error forwarding.
//!
//! Design notes: docs/backend/src-tauri/commands/diagnostics.md

use std::io::Write as _;
use std::path::{Path, PathBuf};

use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::logging;
use crate::state::AppState;

/// Size cap for one log file included in the bundle (keeps a bloated log from sinking export).
const DIAGNOSTICS_LOG_SIZE_CAP: u64 = 32 * 1024 * 1024;
const FRONTEND_DETAIL_MAX_CHARS: usize = 4000;
/// Length cap of the error message body forwarded by the frontend. `message` comes from the
/// renderer with uncontrolled length, so it needs a cap too (a looped long error could write
/// GBs of log).
const FRONTEND_MESSAGE_MAX_CHARS: usize = 512;

// ===================== open_log_folder =====================

/// Open the folder containing the logs. The directory must come from the same source as the
/// logger (`logging::log_dir()`, then `logfile::log_dir()`); Tauri's `app_log_dir` is only a
/// last resort because this app never writes there.
pub(super) fn open_log_folder(app: tauri::AppHandle) -> serde_json::Value {
    let dir: Option<PathBuf> = logging::log_dir()
        .map(Path::to_path_buf)
        .or_else(hifishifter_kernel::logfile::log_dir)
        .or_else(|| app.path().app_log_dir().ok());
    let Some(dir) = dir else {
        return serde_json::json!({ "ok": false, "error": "log directory unavailable" });
    };

    if let Err(e) = std::fs::create_dir_all(&dir) {
        return serde_json::json!({ "ok": false, "error": format!("create log dir failed: {e}") });
    }

    // Mobile has no "open this directory in a file manager" action: the user needs the
    // **path** (to copy), not an unopenable directory. To get logs out, use "export
    // diagnostics" (see `platform::paths::export_dir`).
    if crate::platform::is_mobile() {
        let file = logging::log_file().map(|p| p.to_string_lossy().into_owned());
        // Report fileEnabled: an existing directory does not mean logs exist (verbosity "off"
        // writes nothing), so report whether file logging is on, not just the path.
        let enabled = hifishifter_kernel::log_policy::policy().file_enabled;
        log::info!(
            "[diagnostics] log folder requested on mobile (not openable): {} (file_enabled={enabled})",
            dir.display()
        );
        return serde_json::json!({
            "ok": true,
            "path": dir.to_string_lossy(),
            "file": file,
            // `opened: false` = the file manager was not opened, only the location is
            // reported; the frontend shows the path as copyable text (see `logFolderNotice`).
            "opened": false,
            "fileEnabled": enabled,
            "loggingHealthy": hifishifter_kernel::log_policy::logging_healthy(),
            "lastError": hifishifter_kernel::log_policy::last_error(),
        });
    }

    match app.opener().open_path(dir.to_string_lossy(), None::<&str>) {
        Ok(()) => serde_json::json!({ "ok": true, "path": dir.to_string_lossy() }),
        Err(e) => serde_json::json!({ "ok": false, "error": format!("open folder failed: {e}") }),
    }
}

// ===================== export_diagnostics =====================

/// "Export diagnostics" step 1: choose the output path (sync command on the main thread,
/// where rfd works). The dialog title is passed by the frontend in the current language (same
/// convention as `dialog_title` of `open_audio_dialog_for_source`); empty / missing falls back
/// to the system default.
pub(super) fn pick_diagnostics_output_path(
    app: &tauri::AppHandle,
    dialog_title: Option<String>,
) -> serde_json::Value {
    let default_name = format!(
        "HiFiShifter-diagnostics-{}.zip",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    // Type names and extensions come from the kernel vocabulary
    // (hifishifter_kernel::file_types), the same table as the plugin side, so both hosts
    // show the same dropdown.
    let file_type = &hifishifter_kernel::file_types::DIAGNOSTICS_ZIP;
    let mut dialog = crate::platform::dialog::FileDialog::new()
        .set_file_name(&default_name)
        .add_filter(file_type.name(), &file_type.extension_refs());
    let title = dialog_title.as_deref().map(str::trim).unwrap_or("");
    if !title.is_empty() {
        dialog = dialog.set_title(title);
    }
    let picked = dialog.save_file(app);
    match picked {
        Some(path) => serde_json::json!({ "ok": true, "path": path.to_string_lossy() }),
        None => serde_json::json!({ "ok": false, "canceled": true }),
    }
}

/// "Export diagnostics" step 2: pack system info plus all log files, then run the inference
/// device benchmark and append the result to the zip.
///
/// Order is deliberate: write the base bundle first, then benchmark (ORT session init may hard
/// crash on broken GPU/driver setups; the base bundle would already be on disk).
pub(super) fn export_diagnostics(
    state: State<'_, AppState>,
    output_path: String,
    frontend_settings: Option<serde_json::Value>,
) -> serde_json::Value {
    let out = PathBuf::from(&output_path);
    log::info!(
        "[diagnostics] exporting diagnostics package to {}",
        out.display()
    );

    let _ = crate::logging::flush_logs();
    let settings = build_settings_info(&state, frontend_settings);
    let result = write_base_zip(&out, &build_system_info(&state), &settings);
    // A benchmark failure must not fail the whole export: the error goes into the bundle
    // (`error` field of `benchmark.json`) and the base bundle still succeeds, since the logs
    // are what is needed to debug that very error.
    if result.is_ok() {
        if let Err(error) = append_benchmark(&out) {
            log::warn!("[diagnostics] benchmark failed (bundle kept): {error}");
        }
    }

    match result {
        Ok(()) => {
            if let Err(e) = reveal_in_file_manager(&out) {
                log::warn!("[diagnostics] could not reveal exported file: {e}");
            }
            log::info!("[diagnostics] export finished: {}", out.display());
            serde_json::json!({ "ok": true, "path": output_path })
        }
        Err(error) => {
            log::error!("[diagnostics] export failed: {error}");
            serde_json::json!({ "ok": false, "error": error })
        }
    }
}

/// System info plus runtime state (deliberately no timeline or other project content, to keep
/// user project data out of the bundle).
fn build_system_info(state: &State<'_, AppState>) -> serde_json::Value {
    let rt = state.runtime_info();
    serde_json::json!({
        // Real render timings (p50/p95 of the last 256 background renders): free and closer to
        // the felt speed than a synthetic benchmark.
        "render_stats": super::render_stats::snapshot(),
        "app": {
            "name": env!("CARGO_PKG_NAME"),
            "version": crate::build_info::version(),
        },
        "git": {
            "commit": crate::build_info::commit_full(),
            "commitShort": crate::build_info::commit_short(),
            "dirty": crate::build_info::dirty(),
            "repoUrl": crate::build_info::repo_url(),
        },
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "generatedAt": chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "runtime": {
            "device": rt.device,
            "modelLoaded": rt.model_loaded,
            "audioLoaded": rt.audio_loaded,
            "isPlaying": rt.is_playing,
            "playbackTarget": rt.playback_target,
        },
        "gpuDevices": super::onnx_status::get_gpu_devices(),
        "models": build_models_info(state),
        "dmlAdapters": super::onnx_status::get_dml_adapters(),
        "memory": build_memory_info(),
        "logVerbosity": hifishifter_kernel::log_policy::current().as_str(),
        "sessionId": hifishifter_kernel::log_policy::session_id(),
    })
}

/// Model library state: directory, APK, registered entries, actual files. Needed because
/// "pitch drawing does nothing" is most often missing vocoder weights; see the design notes.
fn build_models_info(state: &State<'_, AppState>) -> serde_json::Value {
    use hifishifter_kernel as kernel;

    let (root, root_error) = match state.app_handle.get() {
        Some(app) => match crate::platform::resources::models_root(app) {
            Ok(dir) => (Some(dir), None),
            Err(error) => (None, Some(error)),
        },
        None => (None, Some("app handle unavailable".to_string())),
    };

    let mut files = Vec::new();
    if let Some(dir) = &root {
        collect_model_files(dir, dir, 0, &mut files);
    }

    serde_json::json!({
        "root": root.as_ref().map(|p| p.display().to_string()),
        "rootError": root_error,
        "apk": crate::platform::resources::apk_path_for_diagnostics()
            .map(|p| p.display().to_string()),
        "registered": {
            "fcpe": kernel::fcpe_onnx_path().map(|p| p.display().to_string()),
            "nsfHifigan": kernel::nsf_hifigan_model_dir().map(|p| p.display().to_string()),
            "hnsep": kernel::hnsep_model_dir().map(|p| p.display().to_string()),
            "game": kernel::game_model_dir().map(|p| p.display().to_string()),
        },
        "files": files,
    })
}

/// Recursively list the model directory (depth <= 3, at most 64 entries): relative path plus
/// byte size. The cap keeps a user-stuffed `models-user/` from bloating the bundle.
fn collect_model_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<serde_json::Value>) {
    const MAX_ENTRIES: usize = 64;
    if depth > 3 || out.len() >= MAX_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_ENTRIES {
            break;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_model_files(root, &path, depth + 1, out);
        } else if meta.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            out.push(serde_json::json!({ "path": relative, "bytes": meta.len() }));
        }
    }
}

/// Memory diagnostics: resident size of process-level caches. Watch whether
/// `clipPitchCache.totalBytes` far exceeds `largestEntryBytes` (entry leak) and whether
/// `inflight` returns to zero after a project switch (analysis thread not exiting).
fn build_memory_info() -> serde_json::Value {
    let pitch = hifishifter_kernel::pitch_analysis::cache::pitch_cache_memory_stats();
    serde_json::json!({
        "clipPitchCache": {
            "entries": pitch.entries,
            "totalBytes": pitch.total_bytes,
            "largestEntryBytes": pitch.largest_entry_bytes,
            "inflight": pitch.inflight,
            "entryLimit": hifishifter_kernel::pitch_analysis::cache::clip_pitch_cache_entry_limit(),
        },
    })
}

/// User settings snapshot: persisted backend config (UI / export / auto-backup / recording /
/// window) plus frontend `localStorage` settings (appearance, custom themes, shortcuts, layout
/// preferences, collected by the panel). Deliberately excludes project data such as the recent
/// list, matching the privacy stance of `build_system_info`.
fn build_settings_info(
    state: &State<'_, AppState>,
    frontend_settings: Option<serde_json::Value>,
) -> serde_json::Value {
    settings_info(
        state.config_dir.get().map(PathBuf::as_path),
        frontend_settings,
    )
}

/// [`build_settings_info`] for a config directory (`None`: no backend settings).
fn settings_info(
    config_dir: Option<&Path>,
    frontend_settings: Option<serde_json::Value>,
) -> serde_json::Value {
    let backend = match config_dir {
        Some(dir) => serde_json::json!({
            "ui": hifishifter_kernel::config::load_ui_settings(dir),
            "export": hifishifter_kernel::config::load_export_settings(dir),
            "autoBackup": hifishifter_kernel::config::load_auto_backup_settings(dir),
            "recording": hifishifter_kernel::config::load_recording_settings(dir),
            "window": hifishifter_kernel::config::load_window_state(dir),
        }),
        None => serde_json::Value::Null,
    };
    serde_json::json!({
        "backend": backend,
        "frontend": frontend_settings.unwrap_or(serde_json::Value::Null),
    })
}

fn write_base_zip(
    out: &Path,
    system_info: &serde_json::Value,
    settings: &serde_json::Value,
) -> Result<(), String> {
    let file = std::fs::File::create(out).map_err(|e| format!("create zip failed: {e}"))?;
    let mut zip = zip::ZipWriter::new(file);

    zip.start_file("system_info.json", crate::zip_util::options_now())
        .map_err(|e| format!("zip add system_info failed: {e}"))?;
    let info = serde_json::to_string_pretty(system_info)
        .map_err(|e| format!("serialize system_info failed: {e}"))?;
    zip.write_all(info.as_bytes())
        .map_err(|e| format!("write system_info failed: {e}"))?;

    zip.start_file("log_policy.json", crate::zip_util::options_now())
        .map_err(|e| format!("zip add log_policy failed: {e}"))?;
    let policy_json =
        serde_json::to_string_pretty(&hifishifter_kernel::log_policy::diagnostics_json())
            .map_err(|e| format!("serialize log_policy failed: {e}"))?;
    zip.write_all(policy_json.as_bytes())
        .map_err(|e| format!("write log_policy failed: {e}"))?;

    zip.start_file("policy_changes.jsonl", crate::zip_util::options_now())
        .map_err(|e| format!("zip add policy_changes failed: {e}"))?;
    zip.write_all(hifishifter_kernel::log_policy::diagnostics_changes_jsonl().as_bytes())
        .map_err(|e| format!("write policy_changes failed: {e}"))?;

    zip.start_file("settings.json", crate::zip_util::options_now())
        .map_err(|e| format!("zip add settings failed: {e}"))?;
    let settings_json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("serialize settings failed: {e}"))?;
    zip.write_all(settings_json.as_bytes())
        .map_err(|e| format!("write settings failed: {e}"))?;

    for path in logging::log_files() {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > DIAGNOSTICS_LOG_SIZE_CAP {
            log::warn!("[diagnostics] skipping oversized log file {name} ({size} bytes)");
            continue;
        }
        match std::fs::File::open(&path) {
            Ok(mut src) => {
                zip.start_file(
                    format!("logs/{name}"),
                    crate::zip_util::options_for_source(&path),
                )
                .map_err(|e| format!("zip add {name} failed: {e}"))?;
                std::io::copy(&mut src, &mut zip)
                    .map_err(|e| format!("write {name} failed: {e}"))?;
            }
            Err(e) => log::warn!("[diagnostics] failed to read log file {name}: {e}"),
        }
    }

    zip.finish()
        .map_err(|e| format!("finish zip failed: {e}"))?;
    Ok(())
}

/// Mobile benchmark.json: a short run plus an environment snapshot. Fields keep the desktop
/// names and meaning; the only differences are `skipped: true` and `smoke`.
fn build_mobile_benchmark_json() -> String {
    // Reuse the existing ONNX diagnostics exit for the environment snapshot: it already handles
    // "onnx feature not compiled" / "model not loaded" and matches the `onnx_status` command.
    let info = hifishifter_kernel::nsf_hifigan_onnx::diagnose_onnx_availability();
    let providers = info.providers.unwrap_or_default();
    let ort_build_info = info.onnx_version.unwrap_or_else(|| "unknown".to_string());
    // 128 frames is about 1.5 s of audio: enough to build a session and run one real inference
    // while finishing within a second.
    const SMOKE_FRAMES: usize = 128;
    let smoke = match hifishifter_kernel::nsf_hifigan_onnx::run_benchmark_smoke(SMOKE_FRAMES, 1) {
        Ok(elapsed_ms) => serde_json::json!({
            "ok": true,
            "frames": SMOKE_FRAMES,
            "runs": 1,
            "elapsedMs": elapsed_ms,
        }),
        Err(error) => serde_json::json!({
            "ok": false,
            "frames": SMOKE_FRAMES,
            "runs": 1,
            "error": error,
        }),
    };
    serde_json::json!({
        "skipped": true,
        "reason": "mobile_single_provider",
        "note": "Android/iOS expose a single execution provider; the full 5-run benchmark cannot change any decision and costs ~80s.",
        "smoke": smoke,
        "availableProviders": providers,
        "ortBuildInfo": ort_build_info,
        "gpuAvailable": false,
        "dmlAvailable": false,
        "benchmarkSamples": 0,
    })
    .to_string()
}

/// Run the inference device benchmark and append it to the zip; failures are written too
/// (they are valuable diagnostics themselves).
fn append_benchmark(zip_path: &Path) -> Result<(), String> {
    // Mobile skips the full benchmark (see `run_benchmark_smoke`): Android / iOS expose a single
    // execution provider, so its decision space is empty yet it costs 80 s. A short run plus
    // environment snapshot proves the model can infer without looking like a hung export.
    let benchmark = if crate::platform::is_mobile() {
        build_mobile_benchmark_json()
    } else {
        log::info!("[diagnostics] running inference-device benchmark (this may take a while)...");
        match super::onnx_status::run_vocoder_benchmark() {
            Ok(results) => serde_json::to_string_pretty(&results)
                .map_err(|e| format!("serialize benchmark failed: {e}"))?,
            Err(error) => serde_json::json!({ "error": error }).to_string(),
        }
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(zip_path)
        .map_err(|e| format!("reopen zip failed: {e}"))?;
    let mut zip =
        zip::ZipWriter::new_append(file).map_err(|e| format!("append zip failed: {e}"))?;
    zip.start_file("benchmark.json", crate::zip_util::options_now())
        .map_err(|e| format!("zip add benchmark failed: {e}"))?;
    zip.write_all(benchmark.as_bytes())
        .map_err(|e| format!("write benchmark failed: {e}"))?;
    zip.finish()
        .map_err(|e| format!("finish zip failed: {e}"))?;
    Ok(())
}

fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    // Reveal the exported zip; failure does not affect the export result. Not attempted on
    // mobile: `reveal_item_in_dir` is a no-op there (see `platform::share`), a silent failure the
    // repo forbids. The export location is already user-visible and the frontend shows the path.
    if crate::platform::is_mobile() {
        log::info!("[diagnostics] exported to {}", path.display());
        return Ok(());
    }
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| format!("reveal failed: {e}"))
}

// ===================== log_frontend_error =====================

// Single-line folding and char truncation live in `kernel::logfile::log_field`: the app and
// plugin share one CWE-117 defence, with the length cap set by the user-selected level.
use hifishifter_kernel::logfile::log_field;

const FRONTEND_REPLAY_MAX_LINES: u64 = 500;

static FRONTEND_REPLAY_LINES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FRONTEND_REPLAY_SUPPRESSED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Replay budget: `true` = write this line normally; `false` = over budget, at most a summary
/// line follows. The summary appears on the **first** suppressed line, then again every
/// `FRONTEND_REPLAY_MAX_LINES` lines: neither silent nor flooding.
fn frontend_replay_budget() -> bool {
    use std::sync::atomic::Ordering;
    let written = FRONTEND_REPLAY_LINES.fetch_add(1, Ordering::Relaxed);
    if written < FRONTEND_REPLAY_MAX_LINES {
        return true;
    }
    let suppressed = FRONTEND_REPLAY_SUPPRESSED.fetch_add(1, Ordering::Relaxed) + 1;
    if suppressed == 1 || suppressed.is_multiple_of(FRONTEND_REPLAY_MAX_LINES) {
        log::warn!(
            target: "frontend",
            "[frontend] {suppressed} line(s) suppressed (replay budget {FRONTEND_REPLAY_MAX_LINES} per session)"
        );
    }
    false
}

pub(super) fn log_frontend_error(
    message: String,
    detail: Option<String>,
    level: Option<String>,
) -> serde_json::Value {
    let policy = hifishifter_kernel::log_policy::policy();
    let requested = level.as_deref().unwrap_or("error");
    let accepted = match requested {
        "warn" => policy.frontend_accept.warn,
        "info" => policy.frontend_accept.info,
        "debug" => policy.frontend_accept.debug,
        _ => policy.frontend_accept.error,
    };
    if !accepted || !policy.file_enabled {
        // The "off" level produces strictly nothing: the command itself writes no log.
        return serde_json::json!({ "ok": true, "suppressed": true });
    }
    // Strip the frontend's own prefix: it sends an already formatted line, and writing it again
    // through the `log` facade would duplicate timestamp, level and target. See
    // `logfile::strip_prefix` (only our own prefix shape is stripped).
    let message = log_field(
        hifishifter_kernel::logfile::strip_prefix(message.trim()),
        FRONTEND_MESSAGE_MAX_CHARS,
    );
    let detail = detail
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .map(|d| log_field(&d, policy.detail_cap_chars.min(FRONTEND_DETAIL_MAX_CHARS)));
    let line = match detail {
        Some(detail) => format!("[frontend] {message} | detail: {detail}"),
        None => format!("[frontend] {message}"),
    };
    // Replay has a budget: a frontend "error, report, error" loop would fill the log. At most
    // [`FRONTEND_REPLAY_MAX_LINES`] lines per process, then summary lines only.
    if !frontend_replay_budget() {
        return serde_json::json!({ "ok": true, "suppressed": true });
    }
    // Use target `frontend`, so per-target statistics do not count frontend lines as backend.
    let level = match requested {
        "warn" => log::Level::Warn,
        "info" => log::Level::Info,
        "debug" => log::Level::Debug,
        _ => log::Level::Error,
    };
    log::log!(target: "frontend", level, "{line}");
    serde_json::json!({ "ok": true })
}

#[cfg(test)]
mod ts_port;

#[cfg(test)]
mod tests {
    use super::*;

    /// **Invariant: one frontend error always occupies exactly one log line.**
    #[test]
    fn a_log_field_never_spans_more_than_one_line() {
        let field = log_field("boom\n[frontend] forged entry\r\nnext\u{7}", 512);
        assert!(!field.contains('\n'), "{field}");
        assert!(!field.contains('\r'), "{field}");
        assert!(!field.contains('\u{7}'), "{field}");
        assert!(field.contains("\\n[frontend] forged entry"), "{field}");
    }

    /// **Invariant: truncation counts characters, not bytes (CJK text is never cut in half).**
    #[test]
    fn truncation_counts_characters_not_bytes() {
        let long = "安".repeat(FRONTEND_MESSAGE_MAX_CHARS + 10);
        let field = log_field(&long, FRONTEND_MESSAGE_MAX_CHARS);
        assert!(field.ends_with("…(truncated)"), "{field}");
        assert_eq!(field.matches('安').count(), FRONTEND_MESSAGE_MAX_CHARS);
    }
}
