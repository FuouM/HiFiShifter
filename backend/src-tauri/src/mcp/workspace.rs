//! Per-session local output workspace and fresh preview job directories.
//!
//! Preview listening output is always a local `.wav` file below a caller-chosen
//! absolute directory, or below the session workspace (`hfs_set_workspace`) /
//! OS-temp fallback. Workspace state never touches the project or undo history.

use super::{draft::Failure, McpControl};
use hifishifter_kernel::sync::MutexExt;
use hifishifter_mcp::{PreviewWorkspace, WorkspaceRequest};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const DEFAULT_ROOT_DIR_NAME: &str = "HiFiShifter-MCP";
pub(super) const MAX_COMPONENT_CHARS: usize = 48;

fn configured(control: &McpControl) -> Option<PathBuf> {
    control.workspace.lock_or_recover().clone()
}

pub(super) fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Session workspace directory, or the OS temp fallback when none is configured.
pub(super) fn effective_root(control: &McpControl) -> PathBuf {
    configured(control).unwrap_or_else(|| std::env::temp_dir().join(DEFAULT_ROOT_DIR_NAME))
}

/// Session preview directory (created lazily).
pub(super) fn preview_dir(control: &McpControl) -> Result<PathBuf, Failure> {
    let dir = effective_root(control).join("previews");
    fs::create_dir_all(&dir).map_err(|e| {
        Failure::new(
            "SAVE_FAILED",
            format!("cannot create preview directory '{}': {e}", dir.display()),
        )
    })?;
    Ok(dir)
}

/// Session waveform directory (created lazily).
pub(super) fn waveform_dir(control: &McpControl) -> Result<PathBuf, Failure> {
    let dir = effective_root(control).join("waveforms");
    fs::create_dir_all(&dir).map_err(|e| {
        Failure::new(
            "SAVE_FAILED",
            format!("cannot create waveform directory '{}': {e}", dir.display()),
        )
    })?;
    Ok(dir)
}

/// Workspace status shared by `hfs_set_workspace` and `hfs_get_context`.
pub(super) fn status(control: &McpControl) -> Value {
    let configured = configured(control);
    let root = configured
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join(DEFAULT_ROOT_DIR_NAME));
    let preview = root.join("previews");
    let waveform = root.join("waveforms");
    json!({
        "ok": true,
        "configured": configured.is_some(),
        "path": configured.as_ref().map(|path| path_string(path)),
        "effective_root": path_string(&root),
        "preview_dir": path_string(&preview),
        "waveform_dir": path_string(&waveform),
        "undoable": false,
        "local_file_only": true,
    })
}

/// Set, clear or read the per-MCP-session local workspace.
///
/// Setting canonicalizes an existing/new absolute directory. Clearing only
/// drops the session binding and never deletes files already written.
pub(super) fn execute(control: &McpControl, request: &WorkspaceRequest) -> Result<Value, Failure> {
    if request.clear == Some(true) && request.path.is_some() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "workspace path and clear=true are mutually exclusive",
        ));
    }
    if let Some(raw) = &request.path {
        let path = Path::new(raw);
        if raw.trim().is_empty() || !path.is_absolute() {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "workspace path must be an absolute local directory",
            ));
        }
        fs::create_dir_all(path).map_err(|e| {
            Failure::new(
                "SAVE_FAILED",
                format!("cannot create workspace directory '{raw}': {e}"),
            )
        })?;
        let canonical = fs::canonicalize(path).map_err(|e| {
            Failure::new(
                "SAVE_FAILED",
                format!("cannot resolve workspace directory '{raw}': {e}"),
            )
        })?;
        if !canonical.is_dir() {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "workspace path must be a directory",
            ));
        }
        *control.workspace.lock_or_recover() = Some(canonical);
    } else if request.clear == Some(true) {
        *control.workspace.lock_or_recover() = None;
    }
    Ok(status(control))
}

/// Sanitize untrusted caller text into a single path component.
///
/// Unicode (including Chinese), spaces and ordinary punctuation are kept;
/// path separators and Windows-reserved characters are replaced with `_`.
/// The result is trimmed, length-bounded, never `.`/`..`, and never a Windows
/// device name.
pub(super) fn sanitize_component(input: &str, fallback: &str, max_chars: usize) -> String {
    let max_chars = max_chars.max(1);
    let mut out = String::new();
    for ch in input.chars().take(max_chars) {
        let safe =
            !ch.is_control() && !matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*');
        out.push(if safe { ch } else { '_' });
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return fallback.to_string();
    }
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")),
            Some(rest) if matches!(rest, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
        );
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Freshly created job directory. Dropping an uncommitted job removes only the
/// fresh directory created by this request; committed jobs and user files are
/// left untouched.
#[derive(Debug)]
pub(super) struct PreviewJob {
    pub(super) directory: String,
    pub(super) job_dir: PathBuf,
    pub(super) manifest_path: PathBuf,
    pub(super) request_id: Option<String>,
    pub(super) reel: bool,
    keep: bool,
}

impl PreviewJob {
    /// Keep the job directory after the response is complete.
    pub(super) fn commit(&mut self) {
        self.keep = true;
    }
}

impl Drop for PreviewJob {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.job_dir);
        }
    }
}

fn create_job_dir(base: &Path, request_id: Option<&str>) -> Result<PathBuf, Failure> {
    let stem = request_id
        .map(|id| sanitize_component(id, "", MAX_COMPONENT_CHARS))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let candidate = base.join(format!("job-{stem}"));
    match fs::create_dir(&candidate) {
        Ok(()) => return Ok(candidate),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(Failure::new(
                "SAVE_FAILED",
                format!(
                    "cannot create preview job directory '{}': {error}",
                    candidate.display()
                ),
            ));
        }
    }
    let unique = base.join(format!("job-{stem}-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&unique).map_err(|error| {
        Failure::new(
            "SAVE_FAILED",
            format!(
                "cannot create preview job directory '{}': {error}",
                unique.display()
            ),
        )
    })?;
    Ok(unique)
}

/// Create a fresh job directory for a preview request.
///
/// With a request-level workspace, `workspace.directory` must be an absolute
/// directory (created if missing). Without one, the session workspace's
/// `previews` directory is used (OS-temp fallback when unconfigured).
pub(super) fn prepare_job(
    control: &McpControl,
    workspace: Option<&PreviewWorkspace>,
) -> Result<PreviewJob, Failure> {
    let (base, request_id, reel) = match workspace {
        Some(workspace) => {
            let raw = workspace.directory.as_str();
            let path = Path::new(raw);
            if raw.trim().is_empty() || !path.is_absolute() {
                return Err(Failure::new(
                    "INVALID_ARGUMENT",
                    "workspace.directory must be an absolute local directory",
                ));
            }
            fs::create_dir_all(path).map_err(|e| {
                Failure::new(
                    "SAVE_FAILED",
                    format!("cannot create workspace directory '{raw}': {e}"),
                )
            })?;
            let canonical = fs::canonicalize(path).map_err(|e| {
                Failure::new(
                    "SAVE_FAILED",
                    format!("cannot resolve workspace directory '{raw}': {e}"),
                )
            })?;
            let request_id = workspace
                .request_id
                .as_ref()
                .filter(|id| !id.trim().is_empty())
                .cloned();
            (canonical, request_id, workspace.reel.unwrap_or(false))
        }
        None => {
            let dir = preview_dir(control)?;
            let canonical = fs::canonicalize(&dir).map_err(|e| {
                Failure::new(
                    "SAVE_FAILED",
                    format!("cannot resolve preview directory '{}': {e}", dir.display()),
                )
            })?;
            (canonical, None, false)
        }
    };
    let job_dir = create_job_dir(&base, request_id.as_deref())?;
    let manifest_path = job_dir.join("manifest.json");
    Ok(PreviewJob {
        directory: path_string(&base),
        job_dir,
        manifest_path,
        request_id,
        reel,
        keep: false,
    })
}

/// Atomically write JSON into `target` (temp file in `dir`, fsync, persist).
pub(super) fn write_json_atomic(dir: &Path, target: &Path, value: &Value) -> Result<(), Failure> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| Failure::new("SERIALIZATION_FAILED", e.to_string()))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    temp.write_all(&bytes)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    temp.persist(target)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests;
