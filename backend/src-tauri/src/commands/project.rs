use crate::state::AppState;
use chrono::Local;
use hifishifter_kernel::project::{
    finalize_timeline_for_session, load_project_file, prepare_timeline_for_project_save,
    project_name_from_path, read_project_file_version, serialize_project_file_for_path,
    CustomScale, ProjectFile, CURRENT_PROJECT_FILE_VERSION,
};
use hifishifter_kernel::sync::MutexExt;
use hifishifter_kernel::time_stretch::{
    update_project_stretch_overrides, update_runtime_stretch_settings, UserStretchAlgorithm,
};
use hifishifter_kernel::unicode_path::normalize_relative_path;
use hifishifter_kernel::{config, models, render_cache, synth_clip_cache};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{State, Window};

/// Project save format. The user picks it explicitly in the app; the path extension is only
/// validated/completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectSaveFormat {
    Hshp,
    Json,
    Zip,
}

impl ProjectSaveFormat {
    /// Every format the dialog can list at once (order is the menu order).
    const ALL: [Self; 3] = [Self::Hshp, Self::Json, Self::Zip];

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hshp" | "hsp" => Some(Self::Hshp),
            "json" => Some(Self::Json),
            "zip" => Some(Self::Zip),
            _ => None,
        }
    }

    pub(crate) fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .as_deref()
        {
            Some("json") => Self::Json,
            Some("zip") => Self::Zip,
            _ => Self::Hshp,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Hshp => "hshp",
            Self::Json => "json",
            Self::Zip => "zip",
        }
    }

    fn filter_name(self) -> &'static str {
        match self {
            Self::Hshp => "HiFiShifter Project",
            Self::Json => "JSON Project",
            Self::Zip => "Archive Zip",
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Hshp => &["hshp", "hsp"],
            Self::Json => &["json"],
            Self::Zip => &["zip"],
        }
    }

    fn matches_extension(self, ext: &str) -> bool {
        match self {
            Self::Hshp => ext.eq_ignore_ascii_case("hshp") || ext.eq_ignore_ascii_case("hsp"),
            Self::Json => ext.eq_ignore_ascii_case("json"),
            Self::Zip => ext.eq_ignore_ascii_case("zip"),
        }
    }
}

fn supported_project_extension(ext: &str) -> bool {
    ["hshp", "hsp", "json", "zip"]
        .iter()
        .any(|value| ext.eq_ignore_ascii_case(value))
}

fn resolve_project_save_path(path: PathBuf, format: ProjectSaveFormat) -> Result<PathBuf, String> {
    let Some(ext) = path.extension().and_then(|value| value.to_str()) else {
        return Ok(path.with_extension(format.extension()));
    };
    if format.matches_extension(ext) {
        return Ok(path);
    }
    if supported_project_extension(ext) {
        return Err("format_extension_mismatch".to_string());
    }
    Err("unsupported_project_extension".to_string())
}

fn serialize_project_file_for_format(
    project_file: &ProjectFile,
    format: ProjectSaveFormat,
) -> Result<Vec<u8>, String> {
    match format {
        ProjectSaveFormat::Json => serde_json::to_vec(project_file).map_err(|e| e.to_string()),
        ProjectSaveFormat::Hshp | ProjectSaveFormat::Zip => {
            rmp_serde::to_vec_named(project_file).map_err(|e| e.to_string())
        }
    }
}

/// Normalize a scale key. The accepted list lives only in `hifishifter_kernel::state::model`.
fn normalize_scale_key(raw: &str) -> String {
    hifishifter_kernel::state::model::normalize_scale_key(raw)
}

fn normalize_custom_scale(input: Option<CustomScale>) -> Option<CustomScale> {
    input.map(|s| s.normalized())
}

fn base_scale_notes(scale: &str) -> Vec<u8> {
    match normalize_scale_key(scale).as_str() {
        "C" => vec![0, 2, 4, 5, 7, 9, 11],
        "Db" => vec![1, 3, 5, 6, 8, 10, 0],
        "D" => vec![2, 4, 6, 7, 9, 11, 1],
        "Eb" => vec![3, 5, 7, 8, 10, 0, 2],
        "E" => vec![4, 6, 8, 9, 11, 1, 3],
        "F" => vec![5, 7, 9, 10, 0, 2, 4],
        "Gb" => vec![6, 8, 10, 11, 1, 3, 5],
        "G" => vec![7, 9, 11, 0, 2, 4, 6],
        "Ab" => vec![8, 10, 0, 1, 3, 5, 7],
        "A" => vec![9, 11, 1, 2, 4, 6, 8],
        "Bb" => vec![10, 0, 2, 3, 5, 7, 9],
        "B" => vec![11, 1, 3, 4, 6, 8, 10],
        _ => vec![0, 2, 4, 5, 7, 9, 11],
    }
}

fn effective_scale_notes(
    base_scale: &str,
    use_custom_scale: bool,
    custom_scale: Option<&CustomScale>,
) -> Vec<u8> {
    if use_custom_scale {
        if let Some(custom) = custom_scale {
            let normalized = custom.normalized();
            if !normalized.notes.is_empty() {
                return normalized.notes;
            }
        }
    }
    base_scale_notes(base_scale)
}

fn normalize_beats_per_bar(raw: u32) -> u32 {
    raw.clamp(1, 32)
}

/// Normalize a grid size. The accepted list lives only in `TimelineSnapSettings`.
fn normalize_grid_size(raw: &str) -> String {
    config::TimelineSnapSettings::normalize_grid_size(raw)
}

use super::common::ok_bool;
use super::core::{get_timeline_state, get_timeline_state_from_ref};

fn update_window_title(window: &Window, name: &str, dirty: bool) {
    let suffix = if dirty { "*" } else { "" };
    let title = format!("HiFiShifter - {}{}", name, suffix);
    let _ = window.set_title(&title);
}

fn latest_clip_end_sec(timeline: &crate::state::TimelineState) -> f64 {
    timeline
        .clips
        .iter()
        .map(|clip| (clip.start_sec + clip.length_sec).max(0.0))
        .fold(0.0_f64, f64::max)
}

fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("zip"))
        .unwrap_or(false)
}

fn save_recent_projects(state: &AppState) {
    let p = state.project.lock_or_recover();
    if let Some(dir) = state.config_dir.get() {
        config::save_recent(dir, &p.recent);
    }
}

fn load_auto_backup_settings(state: &AppState) -> config::AutoBackupSettings {
    if let Some(config_dir) = state.config_dir.get() {
        return config::load_auto_backup_settings(config_dir);
    }
    config::AutoBackupSettings::default()
}

fn load_ui_stretch_defaults(state: &AppState) -> (UserStretchAlgorithm, bool) {
    if let Some(config_dir) = state.config_dir.get() {
        let settings = config::load_ui_settings(config_dir);
        return (
            settings.default_stretch_algorithm,
            settings.default_hifigan_mel_stretch,
        );
    }
    (UserStretchAlgorithm::default(), true)
}

fn sync_runtime_stretch_settings(state: &AppState) {
    let (default_algorithm, default_hifigan_mel_stretch) = load_ui_stretch_defaults(state);
    let project = state.project.lock_or_recover();
    update_runtime_stretch_settings(
        default_algorithm,
        default_hifigan_mel_stretch,
        project.stretch_algorithm_override,
        project.hifigan_mel_stretch_override,
    );
}

fn is_hifishifter_project_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "hshp" | "hsp"))
        .unwrap_or(false)
}

fn save_on_save_backup_path(path: &Path) -> PathBuf {
    // Keep the file name and extension and append "-bak", e.g.:
    // "project.hshp" -> "project.hshp-bak"
    // "project.hsp"  -> "project.hsp-bak"
    if let Some(file_name) = path.file_name().and_then(|s| s.to_str()) {
        let backup_name = format!("{}-bak", file_name);
        if let Some(parent) = path.parent() {
            return parent.join(backup_name);
        } else {
            return PathBuf::from(backup_name);
        }
    }
    // fallback: matches the old behavior
    path.with_extension("hshp-bak")
}

fn rotate_existing_project_file_for_backup(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }

    let backup_path = save_on_save_backup_path(path);
    if backup_path.exists() {
        fs::remove_file(&backup_path).map_err(|e| {
            format!(
                "Failed to remove stale save backup {:?}: {}",
                backup_path, e
            )
        })?;
    }

    fs::rename(path, &backup_path).map_err(|e| {
        format!(
            "Failed to rotate existing project file {:?} to backup {:?}: {}",
            path, backup_path, e
        )
    })?;

    Ok(Some(backup_path))
}

fn restore_rotated_project_backup(backup_path: Option<&PathBuf>, project_path: &Path) {
    let Some(backup_path) = backup_path else {
        return;
    };

    if backup_path.exists() && !project_path.exists() {
        let _ = fs::rename(backup_path, project_path);
    }
}

pub(crate) fn sanitize_file_name_segment(raw: &str) -> String {
    raw.chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => ch,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn resolve_documents_dir(state: &AppState) -> Option<PathBuf> {
    // Same as `commands/synth.rs`: mobile uses the user-visible `platform::paths::documents_dir`.
    if let Some(handle) = state.app_handle.get() {
        if let Some(dir) = crate::platform::paths::documents_dir(handle) {
            return Some(dir);
        }
    }

    if cfg!(target_os = "windows") {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return Some(PathBuf::from(profile).join("Documents"));
        }
    }

    std::env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn resolve_project_folder_for_backup(state: &AppState) -> PathBuf {
    let project = state.project.lock_or_recover();
    if let Some(path) = project.path.as_deref() {
        let p = PathBuf::from(path);
        if let Some(parent) = p.parent() {
            return parent.to_path_buf();
        }
    }
    resolve_documents_dir(state).unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn resolve_project_name_for_backup(state: &AppState) -> String {
    let project = state.project.lock_or_recover();

    if let Some(path) = project.path.as_deref() {
        let stem = Path::new(path)
            .file_stem()
            .and_then(|value| value.to_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("Untitled");
        return sanitize_file_name_segment(stem);
    }

    let name = project.name.trim();
    if name.is_empty() {
        "Untitled".to_string()
    } else {
        sanitize_file_name_segment(name)
    }
}

pub(crate) fn try_apply_time_format_with_fallback(
    template: &str,
    time: chrono::DateTime<Local>,
) -> Result<(String, bool), String> {
    let direct = std::panic::catch_unwind(|| time.format(template).to_string());
    if let Ok(value) = direct {
        return Ok((value, false));
    }

    let escaped = template.replace('%', "%%");
    let escaped_try = std::panic::catch_unwind(|| time.format(&escaped).to_string());
    if let Ok(value) = escaped_try {
        return Ok((value, true));
    }

    Err("auto_backup_invalid_time_format".to_string())
}

fn resolve_timed_backup_output_path(
    state: &AppState,
    template: &str,
    now: chrono::DateTime<Local>,
) -> Result<(PathBuf, bool), String> {
    let normalized_template = if template.trim().is_empty() {
        config::AutoBackupSettings::default().timed_backup_path_template
    } else {
        template.trim().to_string()
    };

    let project_folder = resolve_project_folder_for_backup(state)
        .display()
        .to_string();
    let project_name = resolve_project_name_for_backup(state);

    let replaced = normalized_template
        .replace("<ProjectFolder>", &project_folder)
        .replace("<ProjectName>", &project_name);

    let (formatted, fallback_used) = try_apply_time_format_with_fallback(&replaced, now)?;
    let trimmed = formatted.trim();
    if trimmed.is_empty() {
        return Err("timed_backup_path_resolves_to_empty".to_string());
    }

    let mut output_path = PathBuf::from(trimmed);
    if output_path.is_relative() {
        output_path = resolve_project_folder_for_backup(state).join(output_path);
    }

    Ok((output_path, fallback_used))
}

/// Writes a temp file and fsyncs it; the caller does the rename (some rotate `.old` first).
/// Why `sync_all` is required: docs/backend/src-tauri/commands/project.md.
fn write_tmp_file_fsynced(tmp_path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file =
        fs::File::create(tmp_path).map_err(|e| format!("Failed to write {:?}: {}", tmp_path, e))?;
    file.write_all(bytes)
        .map_err(|e| format!("Failed to write {:?}: {}", tmp_path, e))?;
    file.sync_all()
        .map_err(|e| format!("Failed to flush {:?}: {}", tmp_path, e))?;
    Ok(())
}

fn atomic_write_project_snapshot_to_path(
    state: &AppState,
    output_path: &Path,
) -> Result<(), String> {
    let output_name = project_name_from_path(output_path);
    let project_file = build_project_file_snapshot(state, output_path, &output_name);
    let bytes = serialize_project_file_for_path(&project_file, output_path)?;

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create backup directory {:?}: {}", parent, e))?;
        }
    }

    let tmp_path = {
        let ext = output_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if ext.is_empty() {
            output_path.with_extension("tmp_save")
        } else {
            output_path.with_extension(format!("{}.tmp_save", ext))
        }
    };

    let old_path = {
        let ext = output_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if ext.is_empty() {
            output_path.with_extension("old")
        } else {
            output_path.with_extension(format!("{}.old", ext))
        }
    };

    write_tmp_file_fsynced(&tmp_path, &bytes)?;

    let had_existing_output = output_path.exists();
    if had_existing_output {
        if old_path.exists() {
            fs::remove_file(&old_path).map_err(|e| {
                format!(
                    "Failed to remove stale rollback backup {:?}: {}",
                    old_path, e
                )
            })?;
        }

        fs::rename(output_path, &old_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!(
                "Failed to move existing backup {:?} to rollback path {:?}: {}",
                output_path, old_path, e
            )
        })?;
    }

    if let Err(e) = fs::rename(&tmp_path, output_path) {
        let _ = fs::remove_file(&tmp_path);

        if had_existing_output {
            let _ = fs::rename(&old_path, output_path);
        }

        return Err(format!(
            "Failed to move temporary backup {:?} to {:?}: {}",
            tmp_path, output_path, e
        ));
    }

    if had_existing_output && old_path.exists() {
        let _ = fs::remove_file(&old_path);
    }

    Ok(())
}

/// On save, pins the currently effective stretch settings to concrete values.
/// Rationale: docs/backend/src-tauri/commands/project.md.
fn pinned_stretch_settings(
    algorithm_override: Option<hifishifter_kernel::time_stretch::UserStretchAlgorithm>,
    mel_override: Option<bool>,
    settings: &config::UiSettings,
) -> (hifishifter_kernel::time_stretch::UserStretchAlgorithm, bool) {
    (
        algorithm_override.unwrap_or(settings.default_stretch_algorithm),
        mel_override.unwrap_or(settings.default_hifigan_mel_stretch),
    )
}

pub(crate) fn build_project_file_snapshot(
    state: &AppState,
    project_path: &Path,
    project_name: &str,
) -> ProjectFile {
    let mut tl = state.timeline.lock_or_recover().clone();
    tl.project_sec = latest_clip_end_sec(&tl).max(4.0).ceil();

    let (
        base_scale,
        use_custom_scale,
        custom_scale,
        beats_per_bar,
        time_signature_denominator,
        grid_size,
        notes_markdown,
        notebook_assets,
        stretch_algorithm_override,
        hifigan_mel_stretch_override,
        save_undo_history,
    ) = {
        let p = state.project.lock_or_recover();
        (
            normalize_scale_key(&p.base_scale),
            p.use_custom_scale,
            normalize_custom_scale(p.custom_scale.clone()),
            normalize_beats_per_bar(p.beats_per_bar),
            if matches!(p.time_signature_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
                p.time_signature_denominator
            } else {
                4
            },
            normalize_grid_size(&p.grid_size),
            p.notes_markdown.clone(),
            p.notebook_assets.clone(),
            p.stretch_algorithm_override,
            p.hifigan_mel_stretch_override,
            p.save_undo_history,
        )
    };

    let tl_saved = prepare_timeline_for_project_save(tl, project_path);
    let mut pf = ProjectFile::new(
        project_name.to_string(),
        tl_saved,
        base_scale,
        beats_per_bar,
        time_signature_denominator,
        grid_size,
    );
    pf.use_custom_scale = use_custom_scale && custom_scale.is_some();
    pf.custom_scale = custom_scale;
    pf.notes_markdown = notes_markdown;
    pf.notebook_assets = notebook_assets;
    // Stretch settings are pinned to concrete values on every save (see
    // `pinned_stretch_settings`); runtime semantics (None reads the global) are unchanged.
    let (pinned_algorithm, pinned_mel) = pinned_stretch_settings(
        stretch_algorithm_override,
        hifigan_mel_stretch_override,
        &state.ui_settings_snapshot(),
    );
    pf.synth_config.stretch_algorithm_override = Some(pinned_algorithm);
    pf.synth_config.hifigan_mel_stretch_override = Some(pinned_mel);
    // Per-project switch: save UNDO data with the project (independent of the global default).
    pf.save_undo_history = save_undo_history;
    pf
}

fn unique_entry_path(desired: &str, used_paths: &mut std::collections::HashSet<String>) -> String {
    let desired = normalize_relative_path(desired);
    let path = Path::new(&desired);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or("file")
        .to_string();
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("");

    let mk = |index: usize| -> String {
        let filename = if index == 0 {
            if ext.is_empty() {
                stem.clone()
            } else {
                format!("{}.{}", stem, ext)
            }
        } else if ext.is_empty() {
            format!("{} ({})", stem, index)
        } else {
            format!("{} ({}).{}", stem, index, ext)
        };
        if parent.is_empty() {
            filename
        } else {
            format!("{}/{}", parent.trim_end_matches('/'), filename)
        }
    };

    let mut idx = 0usize;
    loop {
        let candidate = mk(idx);
        if used_paths.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

fn save_project_archive_to_zip_inner(
    state: &AppState,
    zip_path: &Path,
) -> Result<models::TimelineStatePayload, String> {
    let project_name = project_name_from_path(zip_path);
    let project_entry_name = normalize_relative_path(&format!("{}.hshp", project_name));
    let archive_project_virtual_path = PathBuf::from(&project_entry_name);

    // Prune unreferenced notebook entries before archiving; attachment bytes are embedded in
    // the .hshp, so no extra attachment directory is packed.
    let pruned = state.prune_notebook_assets();
    if pruned > 0 {
        log::info!("[notebook] 归档前清理了 {pruned} 条未引用附件");
    }

    let mut pf = build_project_file_snapshot(state, &archive_project_virtual_path, &project_name);

    let current_project_dir = {
        let p = state.project.lock_or_recover();
        p.path
            .as_deref()
            .map(PathBuf::from)
            .and_then(|v| v.parent().map(|x| x.to_path_buf()))
    };

    let mut used_zip_paths = std::collections::HashSet::<String>::new();
    used_zip_paths.insert(project_entry_name.clone());

    let mut source_to_entry = std::collections::HashMap::<String, String>::new();
    let mut archive_logs: Vec<String> = Vec::new();
    archive_logs.push(format!(
        "Archive started at {}",
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    archive_logs.push(format!("Target zip: {}", zip_path.display()));
    archive_logs.push(format!("Embedded project file: {}", project_entry_name));

    pf.timeline.sync_clip_takes_from_flat();
    for clip in pf.timeline.clips.iter_mut() {
        for take in &mut clip.takes {
            let Some(source_path) = take.source_path.clone() else {
                continue;
            };
            if source_path.trim().is_empty() {
                take.source_path = None;
                continue;
            }

            if let Some(existing) = source_to_entry.get(&source_path) {
                take.source_path_relative = Some(existing.clone());
                take.source_path = None;
                continue;
            }

            let abs_path = PathBuf::from(&source_path);
            if !abs_path.is_absolute() || !abs_path.exists() {
                // Missing file / non-absolute path: cannot embed in the archive, skip.
                //
                // Never clear `source_path`: this timeline is what gets written to the archive,
                // so clearing erases the media reference and the Takes open with no audio
                // source. Keep the original path; it recovers once the file is back.
                archive_logs.push(format!(
                    "Skip missing or non-absolute source (kept as-is): {} (clip={}, take={})",
                    source_path, clip.id, take.id
                ));
                continue;
            }

            let relative_candidate = current_project_dir
                .as_ref()
                .and_then(|base_dir| abs_path.strip_prefix(base_dir).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"));

            let desired_entry_path = if let Some(rel) = relative_candidate {
                normalize_relative_path(&rel)
            } else {
                let file_name = abs_path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or("audio.wav");
                normalize_relative_path(&format!("Archived/{}", file_name))
            };

            let unique_entry = unique_entry_path(&desired_entry_path, &mut used_zip_paths);
            if unique_entry != desired_entry_path {
                archive_logs.push(format!(
                    "Name collision resolved: {} -> {}",
                    desired_entry_path, unique_entry
                ));
            }

            source_to_entry.insert(source_path.clone(), unique_entry.clone());
            take.source_path_relative = Some(unique_entry.clone());
            take.source_path = None;
            archive_logs.push(format!(
                "Archive source: {} -> {}",
                source_path, unique_entry
            ));
        }
        let active_take = clip
            .active_take_id
            .as_deref()
            .and_then(|id| clip.takes.iter().find(|t| t.id == id))
            .or_else(|| clip.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(clip);
        }
    }

    let bytes = serialize_project_file_for_path(&pf, Path::new(&project_entry_name))?;
    // Undo history: stored next to the embedded project file (`<name>.hshp-UNDO`) in the
    // archive (None when the setting is off or there is no history; skipped silently).
    let undo_entry_name = normalize_relative_path(&format!(
        "{project_entry_name}{}",
        crate::commands::undo_history_file::UNDO_FILE_SUFFIX
    ));
    used_zip_paths.insert(undo_entry_name.clone());
    let undo_bytes = crate::commands::undo_history_file::serialize_undo_history(state);

    // Atomic save: write a temp file, then rename it to the final path.
    let tmp_path = {
        let ext = zip_path.extension().and_then(|s| s.to_str()).unwrap_or("");
        if ext.is_empty() {
            // No extension: append the suffix directly.
            zip_path.with_extension("tmp_save")
        } else {
            // Keep the extension and append .tmp_save, e.g. .zip.tmp_save.
            let new_ext = format!("{}.tmp_save", ext);
            zip_path.with_extension(new_ext)
        }
    };

    let write_result: Result<(), String> = (|| {
        let file = fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(file);

        zip.start_file(project_entry_name.clone(), crate::zip_util::options_now())
            .map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;

        // Undo-history entry: sibling of the project file above, same archive.
        if let Some(undo_bytes) = undo_bytes.as_ref() {
            zip.start_file(undo_entry_name.clone(), crate::zip_util::options_now())
                .map_err(|e| e.to_string())?;
            zip.write_all(undo_bytes).map_err(|e| e.to_string())?;
        }

        let mut written_entries = std::collections::HashSet::<String>::new();
        for (source_path, zip_entry) in &source_to_entry {
            if !written_entries.insert(zip_entry.clone()) {
                continue;
            } // Stream the write instead of reading the whole file into memory.
            let mut src_file = fs::File::open(source_path).map_err(|e| e.to_string())?;
            // Keep media mtime etc. (and allow >4 GiB recordings via ZIP64).
            zip.start_file(
                zip_entry,
                crate::zip_util::options_for_large_source(Path::new(source_path)),
            )
            .map_err(|e| e.to_string())?;
            std::io::copy(&mut src_file, &mut zip).map_err(|e| e.to_string())?;
        }

        let log_name = format!(
            "{}_{}.log",
            project_name,
            Local::now().format("%Y%m%d_%H%M%S")
        );
        if undo_bytes.is_some() {
            archive_logs.push(format!("Embedded undo history: {}", undo_entry_name));
        }
        archive_logs.push(format!(
            "Archive completed at {}",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        ));
        zip.start_file(log_name.clone(), crate::zip_util::options_now())
            .map_err(|e| e.to_string())?;
        let mut log_text = archive_logs.join("\n");
        log_text.push('\n');
        zip.write_all(log_text.as_bytes())
            .map_err(|e| e.to_string())?;

        // Make sure the ZipWriter finishes and flushes to the underlying file.
        zip.finish().map_err(|e| e.to_string())?;
        Ok(())
    })();

    match write_result {
        Ok(()) => {
            // Replace the final zip with a rollback-able swap (Windows `fs::rename` cannot
            // overwrite an existing target).
            let backup_path = {
                let file_name = zip_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("archive.zip");
                zip_path.with_file_name(format!("{file_name}.replace_backup"))
            };

            let destination_existed = zip_path.exists();
            let mut backup_created = false;

            if destination_existed {
                if backup_path.exists() {
                    fs::remove_file(&backup_path).map_err(|e| {
                        format!(
                            "Failed to remove stale archive backup {:?}: {}",
                            backup_path, e
                        )
                    })?;
                }

                fs::rename(zip_path, &backup_path).map_err(|e| {
                    format!(
                        "Failed to move existing archive {:?} to backup {:?}: {}",
                        zip_path, backup_path, e
                    )
                })?;
                backup_created = true;
            }

            if let Err(rename_err) = fs::rename(&tmp_path, zip_path) {
                let _ = fs::remove_file(&tmp_path);

                if backup_created {
                    let _ = fs::remove_file(zip_path);
                    let _ = fs::rename(&backup_path, zip_path);
                }

                return Err(format!(
                    "Failed to replace archive {:?} with temporary file {:?}: {}",
                    zip_path, tmp_path, rename_err
                ));
            }

            if backup_created {
                fs::remove_file(&backup_path).map_err(|e| {
                    format!(
                        "Archive replaced, but failed to remove backup {:?}: {}",
                        backup_path, e
                    )
                })?;
            }
        }
        Err(e) => {
            // Write failed: try to remove the temp file, then return the original error.
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    }

    Ok(get_timeline_state_from_ref(state))
}

/// Moves imported media of an "unsaved session" into the project media directory and
/// rewrites the absolute paths in the timeline. Must run before the snapshot is built.
/// Failures are only logged; saving the project must not be refused over one audio file.
/// Rationale: docs/backend/src-tauri/commands/project.md.
fn adopt_unsaved_media(state: &AppState, project_path: &Path) {
    let Some(session_dir) = state.import_session_dir() else {
        return;
    };
    if !session_dir.is_dir() {
        return;
    }
    let Some(target_dir) = hifishifter_kernel::media_paths::project_media_dir(project_path) else {
        return;
    };

    let moved = match hifishifter_kernel::media_paths::move_directory(&session_dir, &target_dir) {
        Ok(moved) => moved,
        Err(error) => {
            log::warn!(
                "[import] could not adopt unsaved media into {}: {error}",
                target_dir.display()
            );
            return;
        }
    };
    if moved == 0 {
        let _ = std::fs::remove_dir(&session_dir);
        return;
    }

    let mut rewritten = 0usize;
    {
        let mut timeline = state.timeline.lock_or_recover();
        for clip in &mut timeline.clips {
            for take in &mut clip.takes {
                let Some(source_path) = take.source_path.clone() else {
                    continue;
                };
                if let Some(rebased) = hifishifter_kernel::media_paths::rebase_path(
                    &source_path,
                    &session_dir,
                    &target_dir,
                ) {
                    take.source_path = Some(rebased);
                    rewritten += 1;
                }
            }
            let active_take = clip
                .active_take_id
                .as_deref()
                .and_then(|id| clip.takes.iter().find(|take| take.id == id))
                .or_else(|| clip.takes.first())
                .cloned();
            if let Some(take) = active_take {
                take.apply_to_clip(clip);
            }
        }
    }
    log::info!(
        "[import] adopted {moved} unsaved media file(s) into {} ({rewritten} path(s) rewritten)",
        target_dir.display()
    );
}

pub(crate) fn save_project_to_path_inner(
    state: &AppState,
    window: &Window,
    project_path: String,
    format: ProjectSaveFormat,
) -> Result<models::TimelineStatePayload, String> {
    let path = resolve_project_save_path(PathBuf::from(&project_path), format)?;
    let project_path = path.display().to_string();
    let name = project_name_from_path(&path);
    // Adopt unsaved-session media first: it rewrites take.source_path, so it must precede
    // every step that derives relative paths.
    adopt_unsaved_media(state, &path);
    // Notebook attachments: prune unreferenced entries before building the snapshot (do not
    // reorder), or deleted entries stay in the registry and bloat the project file.
    crate::commands::notebook::prepare_assets_for_save(state);
    // Take the snapshot baseline BEFORE the snapshot: edits made while serializing/writing
    // are not in the written file, so dirty may only be cleared if nothing advanced since
    // the baseline (same rule as link_bridge::submit). See the docs page.
    let saved_timeline_version = state.timeline_version.load(Ordering::Acquire);
    let saved_content_fingerprint = {
        let p = state.project.lock_or_recover();
        crate::link_bridge::project_content_fingerprint(&p)
    };
    let pf = build_project_file_snapshot(state, &path, &name);
    let bytes = serialize_project_file_for_format(&pf, format)?;

    let auto_backup_settings = load_auto_backup_settings(state);
    let rotated_backup =
        if auto_backup_settings.save_on_save_enabled && is_hifishifter_project_path(&path) {
            rotate_existing_project_file_for_backup(&path)?
        } else {
            None
        };

    // Atomic save: a crash or power loss must not corrupt the project file.
    let tmp_path = path.with_extension("tmp_save");
    let write_result: Result<(), String> = (|| {
        write_tmp_file_fsynced(&tmp_path, &bytes)?;
        fs::rename(&tmp_path, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            e.to_string()
        })?;
        Ok(())
    })();

    if let Err(err) = write_result {
        restore_rotated_project_backup(rotated_backup.as_ref(), &path);
        return Err(err);
    }

    {
        let mut p = state.project.lock_or_recover();
        p.name = name;
        p.path = Some(project_path.clone());
        // Clear dirty only if the snapshot is still current (see the baseline note above):
        // if the generation or fingerprint advanced, keep dirty. name/path do not count
        // (see project_content_fingerprint).
        let timeline_stable =
            state.timeline_version.load(Ordering::Acquire) == saved_timeline_version;
        let content_stable =
            crate::link_bridge::project_content_fingerprint(&p) == saved_content_fingerprint;
        if timeline_stable && content_stable {
            p.dirty = false;
        }
        p.recent.retain(|x| x != &project_path);
        p.recent.insert(0, project_path.clone());
        if p.recent.len() > 10 {
            p.recent.truncate(10);
        }
        update_window_title(window, &p.name, p.dirty);
    }

    // Persist the recent-projects list
    save_recent_projects(state);

    // Project identity (cache ownership) + batch commit for the "persist on project save" mode.
    render_cache::set_current_project_id(render_cache::project_id_for_path(Some(&project_path)));
    render_cache::flush_pending();

    Ok(get_timeline_state_from_ref(state))
}

pub(super) fn get_project_meta(state: State<'_, AppState>) -> models::ProjectMetaPayload {
    state.project_meta_payload()
}

pub(super) fn get_auto_backup_settings(state: State<'_, AppState>) -> config::AutoBackupSettings {
    load_auto_backup_settings(state.inner())
}

pub(super) fn save_auto_backup_settings(
    state: State<'_, AppState>,
    settings: config::AutoBackupSettings,
) -> serde_json::Value {
    let normalized = settings.normalized();
    if let Some(config_dir) = state.config_dir.get() {
        config::save_auto_backup_settings(config_dir, &normalized);
    }
    serde_json::json!({ "ok": true, "settings": normalized })
}

pub(super) fn run_timed_auto_backup(
    state: State<'_, AppState>,
    path_template: String,
) -> serde_json::Value {
    let now = Local::now();
    let (mut output_path, fallback_used) =
        match resolve_timed_backup_output_path(state.inner(), &path_template, now) {
            Ok(value) => value,
            Err(error) => {
                return serde_json::json!({ "ok": false, "error": error });
            }
        };

    if output_path.extension().is_none() {
        output_path.set_extension("hshp");
    }

    match atomic_write_project_snapshot_to_path(state.inner(), &output_path) {
        Ok(()) => serde_json::json!({
            "ok": true,
            "path": output_path.display().to_string(),
            "formatFallbackApplied": fallback_used,
        }),
        Err(error) => serde_json::json!({ "ok": false, "error": error }),
    }
}

/// Invalidates all derived caches for one clip on a project switch. Call it for clips of the
/// OLD project; why, and why not clear everything: docs/backend/src-tauri/commands/project.md.
fn switch_safety_invalidate_clip_caches(clip_id: &str) {
    synth_clip_cache::invalidate_clip_all_caches(clip_id);
    hifishifter_kernel::formant_cache::invalidate_formant_cache_for_clip(clip_id);
}

pub(super) fn new_project(
    state: State<'_, AppState>,
    window: Window,
) -> models::TimelineStatePayload {
    // Cancel the old project's background pre-render first so it cannot keep writing caches.
    let _ = crate::commands::playback::cancel_background_render(state.app_handle.get());
    // Also invalidate in-flight channel scans: clip/take ids are routinely reused across
    // project files, so an old scan would write its result into a same-id Take.
    crate::commands::channel_scan::bump_generation();
    // Pitch-analysis cache (curve + per-frame level) is keyed by source content signature and
    // meaningless across projects; entries reach several MB (cap 4096), so clear it. This also
    // bumps the analysis generation so in-flight threads give up.
    crate::commands::pitch_cache::clear_pitch_analysis_caches();
    {
        let mut tl = state.timeline.lock_or_recover();
        // The old project's whole-clip render caches must be invalidated too: old clip_ids
        // never receive another invalidation request.
        for clip in &tl.clips {
            switch_safety_invalidate_clip_caches(&clip.id);
        }
        *tl = crate::state::TimelineState::default();
        state.audio_engine.update_timeline(tl.clone());
        // The new project starts at 0: update_timeline no longer zeroes the engine position,
        // so seek explicitly.
        state.audio_engine.seek_sec(0.0);
    }
    state.clear_history();
    {
        let mut p = state.project.lock_or_recover();
        p.name = "Untitled".to_string();
        p.path = None;
        p.dirty = false;
        p.notes_markdown = String::new();
        p.base_scale = "C".to_string();
        p.custom_scale = None;
        p.use_custom_scale = false;
        p.beats_per_bar = 4;
        p.grid_size = "1/4".to_string();
        p.stretch_algorithm_override = None;
        p.hifigan_mel_stretch_override = None;
        // New projects take the global default (on); opening always tries to read UNDO data.
        p.save_undo_history = state.ui_settings_snapshot().save_undo_history_by_default;
    }
    // Clear notebook attachments too (registry, drop target, staging dir). Call after the
    // locks above are released: reset takes its own lock.
    state.reset_notebook_assets();
    sync_runtime_stretch_settings(state.inner());
    {
        let mut tl = state.timeline.lock_or_recover();
        tl.project_scale_notes = base_scale_notes("C");
        state.audio_engine.update_timeline(tl.clone());
    }
    update_window_title(&window, "Untitled", false);
    // No path: cache owner is "unknown" (0), so "clear current project" cannot delete others.
    render_cache::set_current_project_id(0);
    get_timeline_state(state)
}

pub(super) fn open_project_dialog(app: &tauri::AppHandle) -> serde_json::Value {
    let picked = crate::platform::dialog::FileDialog::new()
        .add_filter("HiFiShifter Project", &["hshp", "hsp"])
        .add_filter("HiFiShifter Backup Project", &["hshp-bak", "hsp-bak"])
        .add_filter("JSON Project", &["json"])
        // A project is a document, not media: mobile files it under imports/ so the media
        // panel stays clean.
        .set_import_target(crate::platform::paths::ImportTarget::Document)
        .pick_file(app);
    match picked {
        None => serde_json::json!({"ok": true, "canceled": true}),
        Some(path) => {
            serde_json::json!({"ok": true, "canceled": false, "path": path.display().to_string()})
        }
    }
}

pub(super) fn open_project(
    state: State<'_, AppState>,
    window: Window,
    project_path: String,
    force: Option<bool>,
) -> models::OpenProjectPayload {
    // Cancel the old project's background pre-render before opening, so it cannot pollute the
    // new project's caches while the timeline is replaced and caches are cleared.
    let _ = crate::commands::playback::cancel_background_render(state.app_handle.get());
    // Invalidate in-flight channel scans too (same reason as new_project: ids are reused).
    crate::commands::channel_scan::bump_generation();
    let path = PathBuf::from(&project_path);
    // Read the bytes; auto-detect MessagePack (v3) or JSON (v1/v2). Read errors are returned
    // to the frontend instead of being treated as an empty file.
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            let mut payload = get_timeline_state(state);
            payload.ok = false;
            return models::OpenProjectPayload {
                timeline: payload,
                error: Some(format!("failed to read project file: {e}")),
                project_version_too_new: None,
                project_file_version: None,
                current_project_file_version: None,
            };
        }
    };
    // Read only the version first: even if a future-version project cannot be fully parsed,
    // we can warn "may be incompatible" before loading.
    let project_file_version = read_project_file_version(&bytes).unwrap_or(0);
    if project_file_version > CURRENT_PROJECT_FILE_VERSION && !force.unwrap_or(false) {
        let mut payload = get_timeline_state(state);
        payload.ok = true;
        return models::OpenProjectPayload {
            timeline: payload,
            error: None,
            project_version_too_new: Some(true),
            project_file_version: Some(project_file_version),
            current_project_file_version: Some(CURRENT_PROJECT_FILE_VERSION),
        };
    }

    let parsed = load_project_file(&bytes);
    let Ok(mut pf) = parsed else {
        let parse_error = parsed
            .err()
            .map(|e| format!("failed to parse project file: {e}"))
            .unwrap_or_else(|| "failed to parse project file".to_string());
        let mut payload = get_timeline_state(state);
        payload.ok = false;
        return models::OpenProjectPayload {
            timeline: payload,
            error: Some(parse_error),
            project_version_too_new: None,
            project_file_version: None,
            current_project_file_version: None,
        };
    };

    // Deserialize, then make session-ready: resolve source paths, materialize the active take
    // projection, fill runtime file metadata, migrate versions. Project open and `-UNDO`
    // reads share these rules (finalize_timeline_for_session) so the paths cannot drift.
    let (finalized_timeline, missing_files) =
        finalize_timeline_for_session(pf.timeline, &path, pf.version);
    pf.timeline = finalized_timeline;

    // Clear all render caches on open so stale pre-renders cannot affect new playback.
    log::info!("[open_project] Clearing all render caches before loading project...");
    // Pitch-analysis cache: meaningless across projects. Also bump the analysis generation so
    // threads still running for the old project drop their results.
    crate::commands::pitch_cache::clear_pitch_analysis_caches();
    // The hnsep cache key is only clip_id+rate+samples: a same-id, same-length clip would hit
    // the previous project's stems, so clear it (rare, full clear is fine).
    hifishifter_kernel::hnsep_onnx::clear_separation_cache();
    // Invalidate the OLD project's clips (`state.timeline`), not those of the incoming
    // `pf.timeline`: caches are keyed by clip_id and only removed on request.
    {
        let old_timeline = state.timeline.lock_or_recover();
        for clip in &old_timeline.clips {
            switch_safety_invalidate_clip_caches(&clip.id);
        }
    }

    {
        let mut tl = state.timeline.lock_or_recover();
        *tl = pf.timeline.clone();
        // Normalize track order (old files may have stale/conflicting `order`; Vec order is
        // the single source of truth for display order, so loading self-heals).
        tl.normalize_track_vec();
        // Normalize the Tempo Map (sort/clamp/add a 0 point) and sync the project base BPM.
        tl.normalize_tempo_map();
        if let Some(points) = tl.tempo_map.as_ref() {
            if let Some(first) = points.first() {
                tl.bpm = first.bpm.clamp(10.0, 960.0);
            }
        }
        // Initialize file metadata + content fingerprint for every clip with a source_path, for
        // external-change detection this session. Runtime only, not persisted.
        for clip in &mut tl.clips {
            crate::state::TimelineState::populate_clip_file_metadata(clip);
        }
        tl.sync_clip_takes_from_flat();
        let normalized_base_scale = normalize_scale_key(&pf.base_scale);
        let normalized_custom_scale = normalize_custom_scale(pf.custom_scale.clone());
        let normalized_use_custom_scale = pf.use_custom_scale && normalized_custom_scale.is_some();
        tl.project_scale_notes = effective_scale_notes(
            &normalized_base_scale,
            normalized_use_custom_scale,
            normalized_custom_scale.as_ref(),
        );
        // The saved playhead is where the project should open: project it to the engine so
        // "open, then play" starts from the visible cursor (the engine alone decides the start
        // position). Order must be update -> seek; both run in order on the engine worker queue.
        let start_sec = tl.playhead_sec.max(0.0);
        state.audio_engine.update_timeline(tl.clone());
        state.audio_engine.seek_sec(start_sec);
    }
    // With a Tempo Map, the project time signature follows the 0-point (numerator/denominator).
    let tempo_map_initial_signature = state
        .timeline
        .lock_or_recover()
        .tempo_map
        .as_ref()
        .and_then(|points| points.first())
        .map(|first| (first.numerator, first.denominator));
    state.clear_history();
    // Always try to read the history regardless of the "save undo history" setting: restore it
    // if a sibling file exists (suffix case-insensitive), else stay "no history" silently.
    // Pass the project's own version: snapshot migration (v4->v5 fake-stereo fold) runs by
    // project version, or the first undo would write unfolded takes back.
    let _ = crate::commands::undo_history_file::load_undo_history(state.inner(), &path, pf.version);
    {
        let mut p = state.project.lock_or_recover();
        p.name = project_name_from_path(&path);
        p.path = Some(project_path.clone());
        p.dirty = false;
        p.notes_markdown = pf.notes_markdown;
        // The per-project switch is restored from the file (missing field defaults to "save").
        p.save_undo_history = pf.save_undo_history;
        p.base_scale = normalize_scale_key(&pf.base_scale);
        p.custom_scale = normalize_custom_scale(pf.custom_scale);
        p.use_custom_scale = pf.use_custom_scale && p.custom_scale.is_some();
        p.beats_per_bar = normalize_beats_per_bar(pf.beats_per_bar);
        p.time_signature_denominator =
            if matches!(pf.time_signature_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
                pf.time_signature_denominator
            } else {
                4
            };
        if let Some((initial_numerator, initial_denominator)) = tempo_map_initial_signature {
            p.beats_per_bar = initial_numerator.unwrap_or(4).clamp(1, 32);
            p.time_signature_denominator = initial_denominator.unwrap_or(4);
        }
        p.grid_size = normalize_grid_size(&pf.grid_size);
        p.stretch_algorithm_override = pf.synth_config.stretch_algorithm_override;
        p.hifigan_mel_stretch_override = pf.synth_config.hifigan_mel_stretch_override;
        // recent list (in-memory)
        p.recent.retain(|x| x != &project_path);
        p.recent.insert(0, project_path.clone());
        if p.recent.len() > 10 {
            p.recent.truncate(10);
        }
        update_window_title(&window, &p.name, p.dirty);
    }
    // Notebook attachments: load the registry (bytes were read with the project; lock released).
    crate::commands::notebook::bind_assets_on_open(state.inner(), pf.notebook_assets.clone());
    // Render-cache project owner, for "clear only the current project's cache".
    render_cache::set_current_project_id(render_cache::project_id_for_path(Some(&project_path)));
    // Defensive repair of old files whose project scale diverges from the Tempo Map initial
    // point (early undo paths did not write back the project record): the initial point wins
    // and the project record (BPM/time signature/scale) is synced to it.
    {
        let mut tl = state.timeline.lock_or_recover();
        let mut p = state.project.lock_or_recover();
        state.sync_project_record_from_tempo_map(&mut tl, &mut p);
    }
    sync_runtime_stretch_settings(state.inner());
    // Background channel scan: folds Takes without an authoritative verdict to mono. It is not
    // done synchronously in `finalize_timeline_for_session`; see the docs page. Request the
    // background pre-render only after the scan (folding invalidates render caches).
    if let Some(handle) = state.app_handle.get() {
        crate::commands::channel_scan::request_channel_scan(handle);
    }

    // Persist the recent-projects list
    save_recent_projects(state.inner());

    let mut payload = get_timeline_state(state);
    if !missing_files.is_empty() {
        payload.missing_files = Some(missing_files);
    }
    models::OpenProjectPayload {
        timeline: payload,
        error: None,
        project_version_too_new: None,
        project_file_version: None,
        current_project_file_version: None,
    }
}

pub(super) fn save_project(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
    window: Window,
    notes_markdown: Option<String>,
) -> serde_json::Value {
    if let Some(notes_markdown) = notes_markdown {
        let mut p = state.project.lock_or_recover();
        p.notes_markdown = notes_markdown;
    }
    let existing_path = {
        let p = state.project.lock_or_recover();
        p.path.clone()
    };
    if let Some(path) = existing_path {
        let format = ProjectSaveFormat::from_path(Path::new(&path));
        return save_project_to_path(
            state,
            window,
            path,
            None,
            None,
            Some(format.extension().to_string()),
        );
    }
    // Mobile: with no path, save into the project library instead of showing SAF; SAF is only
    // for "import from device" and export/share. Why: docs page.
    if crate::platform::is_mobile() {
        let dir = match crate::platform::paths::projects_dir(app) {
            Ok(dir) => dir,
            Err(error) => {
                return serde_json::json!({ "ok": false, "error": error });
            }
        };
        let name = default_project_save_name(&state);
        let path = unique_project_path(&dir, &name);
        return save_project_to_path(
            state,
            window,
            path.to_string_lossy().to_string(),
            None,
            None,
            Some(ProjectSaveFormat::Hshp.extension().to_string()),
        );
    }
    // No path yet -> Save As
    save_project_as(app, state, window, None, None)
}

/// Builds the project-library entries (`list_projects` elements) from directory metadata only
/// (name = file name, time = mtime, size); project contents are not parsed (see docs page).
fn project_library_entries(dir: &std::path::Path, current: Option<&str>) -> Vec<serde_json::Value> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(u64, serde_json::Value)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_project = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("hshp"));
        if !is_project {
            continue;
        }
        let meta = entry.metadata().ok();
        let modified_ms = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        let path_text = path.to_string_lossy().to_string();
        entries.push((
            modified_ms,
            serde_json::json!({
                "path": path_text,
                "name": name,
                "modifiedAtMs": modified_ms,
                "sizeBytes": size_bytes,
                "isCurrent": current.is_some_and(|c| c == path_text),
            }),
        ));
    }
    // Newest first: the first entry should be the project the user just saved.
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    entries.into_iter().map(|(_, value)| value).collect()
}

/// Picks a non-colliding project path in the library dir (`name.hshp` -> `name (2).hshp` ...).
fn unique_project_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = if sanitized.trim().is_empty() {
        "Untitled".to_string()
    } else {
        sanitized.trim().to_string()
    };
    let mut candidate = dir.join(format!("{stem}.hshp"));
    let mut index = 2;
    while candidate.exists() && index < 1000 {
        candidate = dir.join(format!("{stem} ({index}).hshp"));
        index += 1;
    }
    candidate
}

/// Lists the project library (mobile "open project" entry). Also registered on desktop
/// (no side effects) so both builds share one command instead of forking the invoke table.
pub(super) fn list_projects(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
) -> serde_json::Value {
    let dir = match crate::platform::paths::projects_dir(app) {
        Ok(dir) => dir,
        Err(error) => {
            return serde_json::json!({ "ok": false, "error": error, "projects": [] });
        }
    };
    let current = {
        let p = state.project.lock_or_recover();
        p.path.clone()
    };
    let projects = project_library_entries(&dir, current.as_deref());
    serde_json::json!({
        "ok": true,
        "dir": dir.to_string_lossy(),
        "projects": projects,
    })
}

fn default_project_save_name(state: &AppState) -> String {
    let p = state.project.lock_or_recover();
    if p.name.trim().is_empty() {
        "Untitled".to_string()
    } else {
        p.name.clone()
    }
}

/// Filter table of the save dialog. `None` = format not chosen yet: list all savable formats
/// (the path extension decides). `Some(_)` = "save as other format": that format only.
fn project_save_filters(
    format: Option<ProjectSaveFormat>,
) -> Vec<(&'static str, &'static [&'static str])> {
    match format {
        Some(format) => vec![(format.filter_name(), format.extensions())],
        None => ProjectSaveFormat::ALL
            .iter()
            .map(|&format| (format.filter_name(), format.extensions()))
            .collect(),
    }
}

fn project_save_dialog(
    format: Option<ProjectSaveFormat>,
    default_name: &str,
) -> crate::platform::dialog::FileDialog {
    let stem = Path::new(default_name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Untitled");
    let mut dialog = crate::platform::dialog::FileDialog::new();
    for (name, extensions) in project_save_filters(format) {
        dialog = dialog.add_filter(name, extensions);
    }
    let extension = format.map_or("hshp", ProjectSaveFormat::extension);
    dialog.set_file_name(format!("{}.{}", stem, extension))
}

/// Parses the save-dialog format preference. `None` must not lock to `.hshp`: plain save /
/// save-as must allow any supported format. macOS `NSSavePanel` has no file-type dropdown, but
/// rfd merges all filter extensions into `allowedFileTypes`, so all three are reachable;
/// Windows shows a switchable filter dropdown.
fn resolve_save_dialog_format(raw: Option<&str>) -> Result<Option<ProjectSaveFormat>, ()> {
    match raw {
        None => Ok(None),
        Some(value) => ProjectSaveFormat::parse(value).map(Some).ok_or(()),
    }
}

pub(super) fn pick_project_save_path(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
    format: Option<String>,
    default_name: Option<String>,
) -> serde_json::Value {
    let format = match resolve_save_dialog_format(format.as_deref()) {
        Ok(format) => format,
        Err(()) => return serde_json::json!({"ok": false, "error": "unsupported_project_format"}),
    };
    let default_name = default_name
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default_project_save_name(state.inner()));
    match project_save_dialog(format, &default_name).save_file(app) {
        None => serde_json::json!({"ok": true, "canceled": true}),
        Some(path) => serde_json::json!({
            "ok": true,
            "canceled": false,
            "path": path.display().to_string(),
        }),
    }
}

pub(super) fn save_project_as(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
    window: Window,
    format: Option<String>,
    notes_markdown: Option<String>,
) -> serde_json::Value {
    if let Some(notes_markdown) = notes_markdown {
        let mut p = state.project.lock_or_recover();
        p.notes_markdown = notes_markdown;
    }
    let default_name = default_project_save_name(state.inner());
    let format = match resolve_save_dialog_format(format.as_deref()) {
        Ok(format) => format,
        Err(()) => return serde_json::json!({"ok": false, "error": "unsupported_project_format"}),
    };
    let picked = project_save_dialog(format, &default_name).save_file(app);
    match picked {
        None => serde_json::json!({"ok": true, "canceled": true}),
        Some(path) => {
            // No preset format: the path extension decides. Preset format: keep the one chosen
            // for "save as other format"; a mismatching extension errors in save_project_to_path.
            let format = format.unwrap_or_else(|| ProjectSaveFormat::from_path(&path));
            save_project_to_path(
                state,
                window,
                path.display().to_string(),
                None,
                None,
                Some(format.extension().to_string()),
            )
        }
    }
}

/// Reads the version of an existing HiFiShifter project file at the target path (only if the
/// target really is one).
///
/// - Returns `None` if the target is missing, not a project file, or unreadable (no overwrite
///   warning needed).
/// - ZIP archives are containers, not project files; the check is skipped.
fn detect_save_target_version_conflict(path: &Path) -> Option<u32> {
    if !path.exists() {
        return None;
    }
    if is_zip_path(path) {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("hshp") | Some("hsp") | Some("json")) {
        return None;
    }
    let bytes = fs::read(path).unwrap_or_default();
    if bytes.is_empty() {
        return None;
    }
    read_project_file_version(&bytes)
}

/// Saves to the given path. If the target is an existing HiFiShifter project of a different
/// version, returns a version-conflict signal instead of overwriting so the frontend can ask
/// for confirmation (force=true means confirmed).
pub(super) fn save_project_to_path(
    state: State<'_, AppState>,
    window: Window,
    project_path: String,
    notes_markdown: Option<String>,
    force: Option<bool>,
    format: Option<String>,
) -> serde_json::Value {
    if let Some(notes_markdown) = notes_markdown {
        let mut p = state.project.lock_or_recover();
        p.notes_markdown = notes_markdown;
    }
    let requested_format = match format.as_deref() {
        Some(raw) => match ProjectSaveFormat::parse(raw) {
            Some(format) => format,
            None => return serde_json::json!({"ok": false, "error": "unsupported_project_format"}),
        },
        None => ProjectSaveFormat::from_path(Path::new(&project_path)),
    };
    let path = match resolve_project_save_path(PathBuf::from(&project_path), requested_format) {
        Ok(path) => path,
        Err(error) => return serde_json::json!({"ok": false, "error": error}),
    };
    let project_path = path.display().to_string();

    if requested_format != ProjectSaveFormat::Zip && !force.unwrap_or(false) {
        if let Some(existing_version) = detect_save_target_version_conflict(&path) {
            if existing_version != CURRENT_PROJECT_FILE_VERSION {
                return serde_json::json!({
                    "ok": false,
                    "canceled": false,
                    "versionConflict": true,
                    "path": project_path,
                    "format": requested_format.extension(),
                    "existingVersion": existing_version,
                    "currentVersion": CURRENT_PROJECT_FILE_VERSION,
                    "existingIsNewer": existing_version > CURRENT_PROJECT_FILE_VERSION,
                });
            }
        }
    }

    if requested_format == ProjectSaveFormat::Zip {
        match save_project_archive_to_zip_inner(state.inner(), &path) {
            Ok(timeline) => {
                // The undo history is packed into the archive next to the embedded project file
                // (`<name>.hshp-UNDO`), not saved outside it.
                return serde_json::json!({
                    "ok": true,
                    "canceled": false,
                    "path": project_path,
                    "archived": true,
                    "timeline": timeline
                });
            }
            Err(e) => {
                return serde_json::json!({"ok": false, "error": e});
            }
        }
    }

    match save_project_to_path_inner(
        state.inner(),
        &window,
        project_path.clone(),
        requested_format,
    ) {
        Ok(timeline) => {
            // After a successful write, also write the undo history (silent if off or failed).
            let _ = crate::commands::undo_history_file::save_undo_history(state.inner(), &path);
            serde_json::json!({"ok": true, "canceled": false, "path": project_path, "timeline": timeline })
        }
        Err(e) => serde_json::json!({"ok": false, "error": e}),
    }
}

pub(super) fn close_window(window: Window) -> serde_json::Value {
    let _ = window.close();
    ok_bool()
}

/// Writes the notebook content as one undoable step. Consecutive writes are merged by history
/// structure in the backend (see `AppState::set_notes_markdown`), independent of frontend
/// timing. The notebook is not on the timeline, so this neither touches the audio engine nor
/// returns a timeline payload; it returns only project meta.
pub(super) fn set_project_notes(
    state: State<'_, AppState>,
    notes_markdown: String,
) -> serde_json::Value {
    state.set_notes_markdown(notes_markdown);
    serde_json::json!({
        "ok": true,
        "project": state.project_meta_payload(),
    })
}

pub(super) fn set_project_base_scale(
    state: State<'_, AppState>,
    base_scale: String,
) -> serde_json::Value {
    let normalized = normalize_scale_key(&base_scale);
    let (name, changed, was_clean) = {
        let mut p = state.project.lock_or_recover();
        if p.base_scale == normalized && !p.use_custom_scale {
            return serde_json::json!({ "ok": true, "base_scale": p.base_scale });
        }
        let was_clean = !p.dirty;
        p.base_scale = normalized.clone();
        p.use_custom_scale = false;
        p.dirty = true;
        (p.name.clone(), true, was_clean)
    };

    if changed && was_clean {
        if let Some(handle) = state.app_handle.get() {
            use tauri::Manager;
            if let Some(win) = handle.get_webview_window("main") {
                let title = format!("HiFiShifter - {}*", name);
                let _ = win.set_title(&title);
            }
        }
    }

    {
        let mut tl = state.timeline.lock_or_recover();
        // A scale change syncs to the Tempo Map initial point: checkpoint first or that change
        // cannot be undone (same convention as set_timeline_tempo_map).
        if tl.tempo_map.is_some() {
            state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditProjectSettings);
        }
        tl.project_scale_notes = base_scale_notes(&normalized);
        // The initial point is the project base record: sync the scale change into it.
        if let Some(points) = tl.tempo_map.as_mut() {
            if let Some(first) = points.first_mut() {
                first.scale = Some(crate::state::TempoScaleData {
                    key: Some(normalized.clone()),
                    name: None,
                    notes: None,
                });
            }
        }
        state.audio_engine.update_timeline(tl.clone());
        // The scale affects scale-dependent rendering (e.g. sub-track degree offsets) wherever a
        // sub-track Tempo Map scale does not override it: invalidate caches, re-run pre-render.
        for clip in &tl.clips {
            synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
    }
    if let Some(handle) = state.app_handle.get() {
        crate::commands::playback::request_background_render(handle);
    }

    let payload = state.project_meta_payload();
    serde_json::json!({ "ok": true, "project": payload })
}

pub(super) fn set_project_custom_scale(
    state: State<'_, AppState>,
    custom_scale: CustomScale,
) -> serde_json::Value {
    let normalized = custom_scale.normalized();
    let (name, changed, was_clean) = {
        let mut p = state.project.lock_or_recover();
        let changed = p.custom_scale.as_ref().map(|s| (&s.id, &s.name, &s.notes))
            != Some((&normalized.id, &normalized.name, &normalized.notes))
            || !p.use_custom_scale;
        if !changed {
            return serde_json::json!({ "ok": true, "project": state.project_meta_payload() });
        }
        let was_clean = !p.dirty;
        p.custom_scale = Some(normalized.clone());
        p.use_custom_scale = true;
        p.dirty = true;
        (p.name.clone(), true, was_clean)
    };

    if changed && was_clean {
        if let Some(handle) = state.app_handle.get() {
            use tauri::Manager;
            if let Some(win) = handle.get_webview_window("main") {
                let title = format!("HiFiShifter - {}*", name);
                let _ = win.set_title(&title);
            }
        }
    }

    {
        let mut tl = state.timeline.lock_or_recover();
        // As in set_project_base_scale: the Tempo Map initial point is rewritten, so checkpoint.
        if tl.tempo_map.is_some() {
            state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditProjectSettings);
        }
        tl.project_scale_notes = normalized.notes.clone();
        // The initial point is the project base record: sync the scale change into it.
        if let Some(points) = tl.tempo_map.as_mut() {
            if let Some(first) = points.first_mut() {
                first.scale = Some(crate::state::TempoScaleData {
                    key: None,
                    name: Some(normalized.name.clone()),
                    notes: Some(normalized.notes.clone()),
                });
            }
        }
        state.audio_engine.update_timeline(tl.clone());
        // The scale affects scale-dependent rendering (e.g. sub-track degree offsets) wherever a
        // sub-track Tempo Map scale does not override it: invalidate caches, re-run pre-render.
        for clip in &tl.clips {
            synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
    }
    if let Some(handle) = state.app_handle.get() {
        crate::commands::playback::request_background_render(handle);
    }

    serde_json::json!({ "ok": true, "project": state.project_meta_payload() })
}

pub(super) fn set_project_timeline_settings(
    state: State<'_, AppState>,
    beats_per_bar: u32,
    time_signature_denominator: u32,
    grid_size: String,
) -> serde_json::Value {
    let normalized_beats = normalize_beats_per_bar(beats_per_bar);
    let normalized_denominator = if matches!(time_signature_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        time_signature_denominator
    } else {
        4
    };
    let normalized_grid = normalize_grid_size(&grid_size);

    let (name, changed, was_clean) = {
        let mut p = state.project.lock_or_recover();
        let changed = p.beats_per_bar != normalized_beats
            || p.time_signature_denominator != normalized_denominator
            || p.grid_size != normalized_grid;
        if !changed {
            return serde_json::json!({ "ok": true, "project": state.project_meta_payload() });
        }
        let was_clean = !p.dirty;
        p.beats_per_bar = normalized_beats;
        p.time_signature_denominator = normalized_denominator;
        p.grid_size = normalized_grid;
        p.dirty = true;
        (p.name.clone(), true, was_clean)
    };

    // With a Tempo Map, a time-signature change syncs to the 0-point (consistent fallback
    // after the Tempo Map is deleted).
    {
        let mut tl = state.timeline.lock_or_recover();
        // The initial point is rewritten: checkpoint first (same as the two commands above).
        if tl.tempo_map.is_some() {
            state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditProjectSettings);
        }
        if let Some(points) = tl.tempo_map.as_mut() {
            if let Some(first) = points.first_mut() {
                first.numerator = Some(normalized_beats);
                first.denominator = Some(normalized_denominator);
            }
            state.audio_engine.update_timeline(tl.clone());
        }
    }

    // Grid / time-signature changes affect the metronome click table; rebuild it.
    crate::commands::playback::refresh_metronome_schedule(&state);

    if changed && was_clean {
        if let Some(handle) = state.app_handle.get() {
            use tauri::Manager;
            if let Some(win) = handle.get_webview_window("main") {
                let title = format!("HiFiShifter - {}*", name);
                let _ = win.set_title(&title);
            }
        }
    }

    serde_json::json!({ "ok": true, "project": state.project_meta_payload() })
}

pub(super) fn set_project_stretch_settings(
    state: State<'_, AppState>,
    stretch_algorithm_override: Option<UserStretchAlgorithm>,
    hifigan_mel_stretch_override: Option<bool>,
) -> serde_json::Value {
    let (name, changed, was_clean) = {
        let mut p = state.project.lock_or_recover();
        let changed = p.stretch_algorithm_override != stretch_algorithm_override
            || p.hifigan_mel_stretch_override != hifigan_mel_stretch_override;
        if !changed {
            return serde_json::json!({ "ok": true, "project": state.project_meta_payload() });
        }
        let was_clean = !p.dirty;
        p.stretch_algorithm_override = stretch_algorithm_override;
        p.hifigan_mel_stretch_override = hifigan_mel_stretch_override;
        p.dirty = true;
        (p.name.clone(), true, was_clean)
    };

    if changed && was_clean {
        if let Some(handle) = state.app_handle.get() {
            use tauri::Manager;
            if let Some(win) = handle.get_webview_window("main") {
                let title = format!("HiFiShifter - {}*", name);
                let _ = win.set_title(&title);
            }
        }
    }

    update_project_stretch_overrides(stretch_algorithm_override, hifigan_mel_stretch_override);
    {
        let timeline = state.timeline.lock_or_recover().clone();
        for clip in &timeline.clips {
            synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
        state.audio_engine.update_timeline(timeline);
    }
    if let Some(handle) = state.app_handle.get() {
        crate::commands::playback::request_background_render(handle);
    }
    serde_json::json!({ "ok": true, "project": state.project_meta_payload() })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stretch_pinning_tests {
    use super::pinned_stretch_settings;
    use hifishifter_kernel::config::UiSettings;
    use hifishifter_kernel::time_stretch::UserStretchAlgorithm;

    /// An explicit choice must be written to the project file unchanged.
    #[test]
    fn an_explicit_choice_is_written_as_is() {
        let settings = UiSettings::default();
        let (algorithm, mel) = pinned_stretch_settings(
            Some(UserStretchAlgorithm::Soundtouch),
            Some(false),
            &settings,
        );
        assert_eq!(algorithm, UserStretchAlgorithm::Soundtouch);
        assert!(!mel);
    }

    /// With no explicit choice (new project / old file), the global value at save time is
    /// pinned. This is the core guarantee; see the docs page.
    #[test]
    fn an_inherited_value_is_pinned_at_save_time() {
        let mut settings = UiSettings::default();
        settings.default_stretch_algorithm = UserStretchAlgorithm::Linear;
        settings.default_hifigan_mel_stretch = false;

        let (algorithm, mel) = pinned_stretch_settings(None, None, &settings);
        assert_eq!(algorithm, UserStretchAlgorithm::Linear);
        assert!(!mel);

        // After pinning, a later global change must not change the project's value.
        settings.default_stretch_algorithm = UserStretchAlgorithm::Signalsmith;
        let (again, _) = pinned_stretch_settings(Some(algorithm), Some(mel), &settings);
        assert_eq!(again, UserStretchAlgorithm::Linear);
    }
}
