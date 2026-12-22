// Launch argument parsing: recognise importable file paths passed by the OS and trigger
// the matching open/import flow after startup.

use std::ffi::OsString;
use std::path::Path;

fn normalize_candidate(arg: &str) -> String {
    let trimmed = arg.trim();
    // Some launchers keep the outer quotes; strip them.
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

pub fn is_project_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            ext.eq_ignore_ascii_case("hshp")
                || ext.eq_ignore_ascii_case("hsp")
                // Backup suffixes: the frontend dnd / file browser accept hshp-bak and
                // hsp-bak; launch args must use the same whitelist, otherwise double-clicking
                // a backup project silently opens a blank project.
                || ext.eq_ignore_ascii_case("hshp-bak")
                || ext.eq_ignore_ascii_case("hsp-bak")
                || ext.eq_ignore_ascii_case("json")
        })
        .unwrap_or(false)
}

pub fn is_reaper_project_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("rpp") || ext.eq_ignore_ascii_case("rpp-bak"))
        .unwrap_or(false)
}

pub fn is_vocalshifter_project_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("vshp") || ext.eq_ignore_ascii_case("vsp"))
        .unwrap_or(false)
}

pub fn is_audio_file_path(path: &Path) -> bool {
    hifishifter_kernel::media::is_media_extension(path)
}

pub fn is_supported_launch_file_path(path: &Path) -> bool {
    is_project_file_path(path)
        || is_reaper_project_file_path(path)
        || is_vocalshifter_project_file_path(path)
        || is_audio_file_path(path)
}

pub fn extract_project_path_from_args<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter();
    // Skip argv[0] (the executable path).
    let _ = iter.next();

    for arg in iter {
        let raw = arg.into();
        let raw = raw.to_string_lossy();
        let candidate = normalize_candidate(&raw);
        if candidate.is_empty() {
            continue;
        }

        let path = Path::new(&candidate);
        if !is_supported_launch_file_path(path) {
            continue;
        }

        if path.exists() {
            return Some(candidate);
        }
    }

    None
}

/// Converts a macOS LaunchServices `file://` URL into a supported local path.
#[cfg(any(target_os = "macos", test))]
///
/// Only the file scheme is accepted, with the launch-arg whitelist (project / Reaper /
/// VocalShifter / media). Apple Events may deliver http URLs; other schemes are rejected.
pub fn path_from_open_url(url: &tauri::Url) -> Option<std::path::PathBuf> {
    if url.scheme() != "file" {
        return None;
    }
    let path = url.to_file_path().ok()?;
    is_supported_launch_file_path(&path).then_some(path)
}

/// Takes the first supported local path from a set of Opened URLs.
#[cfg(any(target_os = "macos", test))]
///
/// The product opens one project at a time; the caller logs a warning for extra files.
pub fn pick_supported_open_url(urls: &[tauri::Url]) -> Option<std::path::PathBuf> {
    urls.iter().find_map(path_from_open_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(name)
    }

    #[test]
    fn project_suffixes_include_backups() {
        for name in ["a.hshp", "a.HSP", "a.hshp-bak", "a.hsp-bak", "a.json"] {
            assert!(is_project_file_path(&project(name)), "{name}");
        }
        assert!(!is_project_file_path(&project("a.txt")));
    }

    #[test]
    fn reaper_suffixes_include_backups() {
        assert!(is_reaper_project_file_path(&project("a.rpp")));
        assert!(is_reaper_project_file_path(&project("a.rpp-bak")));
        assert!(!is_reaper_project_file_path(&project("a.hshp")));
    }

    #[test]
    fn open_url_decodes_spaces_and_unicode() {
        // Build the URL with from_file_path: Windows file:// URLs need a drive letter, and a
        // hand-written /tmp is rejected by the url crate there.
        let original = std::env::temp_dir().join("My Project 测试.hshp");
        let url = tauri::Url::from_file_path(&original).unwrap();
        let path = path_from_open_url(&url).expect("supported file url");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            original.file_name().and_then(|name| name.to_str())
        );
    }

    #[test]
    fn open_url_rejects_non_file_and_unknown_suffix() {
        let http = tauri::Url::parse("https://example.com/a.hshp").unwrap();
        assert!(path_from_open_url(&http).is_none());
        let txt_path = std::env::temp_dir().join("a.txt");
        let txt = tauri::Url::from_file_path(&txt_path).unwrap();
        assert!(path_from_open_url(&txt).is_none());
    }

    #[test]
    fn pick_supported_open_url_returns_first_supported() {
        let dir = std::env::temp_dir();
        let urls = vec![
            tauri::Url::from_file_path(dir.join("a.txt")).unwrap(),
            tauri::Url::from_file_path(dir.join("b.hshp")).unwrap(),
            tauri::Url::from_file_path(dir.join("c.hsp")).unwrap(),
        ];
        assert_eq!(
            pick_supported_open_url(&urls)
                .and_then(|path| path.file_name().map(|name| name.to_owned())),
            Some(std::ffi::OsString::from("b.hshp"))
        );
    }
}
