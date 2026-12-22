//! Shared naming helpers of the command layer: window title, file-name segments, project
//! name/folder and the `<time format>` part of path templates (export, backup, recording).

use crate::state::AppState;
use chrono::format::{Item, StrftimeItems};
use hifishifter_kernel::sync::MutexExt;
use std::path::{Path, PathBuf};
use tauri::Window;

pub(super) fn update_window_title(window: &Window, name: &str, dirty: bool) {
    let suffix = if dirty { "*" } else { "" };
    let _ = window.set_title(&format!("HiFiShifter - {name}{suffix}"));
}

/// Replaces the characters Windows forbids in file names with `_` and trims.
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

/// The user's documents directory. Mobile needs a directory the user can find (Android/media),
/// not the system-hidden Android/data/<pkg>/files/Documents; see
/// `platform::paths::documents_dir`.
pub(super) fn resolve_documents_dir(state: &AppState) -> Option<PathBuf> {
    if let Some(handle) = state.app_handle.get() {
        if let Some(dir) = crate::platform::paths::documents_dir(handle) {
            return Some(dir);
        }
    }
    crate::platform::paths::documents_dir_from_env()
}

/// The folder of the saved project, else the documents directory, else `.`.
pub(crate) fn resolve_project_folder(state: &AppState) -> PathBuf {
    let project = state.project.lock_or_recover();
    if let Some(path) = project.path.as_deref() {
        if let Some(parent) = Path::new(path).parent() {
            return parent.to_path_buf();
        }
    }
    resolve_documents_dir(state).unwrap_or_else(|| PathBuf::from("."))
}

/// The saved project's file stem, else its name, else `Untitled`; sanitized for file names.
pub(crate) fn resolve_project_name(state: &AppState) -> String {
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

/// Formats the strftime specifiers of a path template with `time`. Returns the text and
/// whether the template had invalid specifiers: those are written literally instead (only the
/// broken `%`, valid specifiers around it still format). Never panics: chrono's `Display`
/// panics on an invalid item, so the template is validated before formatting.
pub(crate) fn apply_time_format<Tz: chrono::TimeZone>(
    template: &str,
    time: chrono::DateTime<Tz>,
) -> (String, bool)
where
    Tz::Offset: std::fmt::Display,
{
    if is_valid_time_format(template) {
        return (time.format(template).to_string(), false);
    }
    let sanitized = sanitize_time_format(template);
    let safe = if is_valid_time_format(&sanitized) {
        sanitized
    } else {
        template.replace('%', "%%")
    };
    (time.format(&safe).to_string(), true)
}

fn is_valid_time_format(template: &str) -> bool {
    !StrftimeItems::new(template).any(|item| matches!(item, Item::Error))
}

/// Escapes every `%` that is not part of a complete two-character specifier to `%%`: valid
/// date specifiers (e.g. `%Y%m%d`) stay, a dangling `%` becomes a literal.
fn sanitize_time_format(template: &str) -> String {
    // Allowed date specifiers: the common two-character set of `chrono::format::strftime`.
    const SPECIFIERS: &[char] = &[
        'a', 'A', 'b', 'B', 'c', 'C', 'd', 'D', 'e', 'f', 'F', 'g', 'G', 'h', 'H', 'I', 'j', 'k',
        'l', 'm', 'M', 'n', 'p', 'P', 'r', 'R', 's', 'S', 't', 'T', 'u', 'U', 'V', 'w', 'W', 'x',
        'X', 'y', 'Y', 'z', 'Z', '%',
    ];
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some(next) if SPECIFIERS.contains(&next) => {
                out.push('%');
                out.push(next);
                chars.next();
            }
            _ => out.push_str("%%"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    fn at() -> chrono::DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
    }

    #[test]
    fn valid_templates_format_without_fallback() {
        assert_eq!(
            apply_time_format("a_%Y%m%d-%H%M%S", at()),
            ("a_20260304-050607".to_string(), false)
        );
        // Padding modifiers are valid chrono specifiers, not fallbacks.
        assert_eq!(apply_time_format("%-d", at()), ("4".to_string(), false));
        assert_eq!(
            apply_time_format("100%%", at()),
            ("100%".to_string(), false)
        );
    }

    #[test]
    fn invalid_specifiers_become_literal_and_report_fallback() {
        assert_eq!(apply_time_format("x%", at()), ("x%".to_string(), true));
        assert_eq!(
            apply_time_format("%Q-%Y", at()),
            ("%Q-2026".to_string(), true)
        );
    }
}

#[cfg(test)]
mod ts_port;
