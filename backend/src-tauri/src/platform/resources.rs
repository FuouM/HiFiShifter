//! Locating and materialising bundled resources (models); on Android `resource_dir()` is a
//! URL, so models are extracted from the APK.
//!
//! Design notes: docs/backend/src-tauri/platform/resources.md

// `Path` is only used on the Android materialisation path; the import follows the cfg.
#[cfg(target_os = "android")]
use std::path::Path;
use std::path::PathBuf;

use tauri::Manager;

/// Model directory; callers hand it to `hifishifter_kernel::model_store::resolve_and_register`.
pub fn models_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if !crate::platform::is_mobile() {
        // Desktop: unchanged from before the refactor.
        let res_dir = app
            .path()
            .resource_dir()
            .map_err(|error| format!("resource dir unresolved: {error}"))?;
        return Ok(res_dir.join("models"));
    }

    #[cfg(target_os = "ios")]
    {
        // iOS `resource_dir()` is a real directory in the bundle: no materialisation needed.
        let res_dir = app
            .path()
            .resource_dir()
            .map_err(|error| format!("resource dir unresolved: {error}"))?;
        return Ok(res_dir.join("models"));
    }

    #[cfg(target_os = "android")]
    {
        let base = app
            .path()
            .app_data_dir()
            .map_err(|error| format!("app data dir unresolved: {error}"))?;
        let target = base.join("models");
        materialize_from_apk(&target)?;
        return Ok(target);
    }

    #[allow(unreachable_code)]
    Err("models root unresolved on this surface".to_string())
}

/// Diagnostics: which APK this materialisation read (tells "not in the package" from
/// "materialisation failed").
pub fn apk_path_for_diagnostics() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        android_apk_path()
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

/// Materialises `assets/models/**` of the APK into `target`. Idempotent per file by equal
/// length (a truncated model is worse than none).
#[cfg(target_os = "android")]
fn materialize_from_apk(target: &Path) -> Result<(), String> {
    let Some(apk) = android_apk_path() else {
        return Err(
            "android APK path not found; cannot materialize bundled models (set HIFISHIFTER_ANDROID_APK to override)"
                .to_string(),
        );
    };
    let file = std::fs::File::open(&apk)
        .map_err(|error| format!("open apk {}: {error}", apk.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("read apk as zip: {error}"))?;

    std::fs::create_dir_all(target)
        .map_err(|error| format!("create {}: {error}", target.display()))?;

    let mut copied = 0usize;
    for index in 0..archive.len() {
        let mut entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("[resources] apk entry #{index} unreadable: {error}");
                continue;
            }
        };
        // zip 9 `name()` returns a `Result`; `into_owned` also ends the immutable borrow of
        // `entry` that `std::io::copy(&mut entry, ..)` needs mutably.
        let Ok(name) = entry.name() else {
            log::warn!("[resources] apk entry #{index} has a non-UTF-8 name; skipped");
            continue;
        };
        let name = name.into_owned();
        let Some(relative) = name.strip_prefix("assets/models/") else {
            continue;
        };
        if relative.is_empty() || relative.ends_with('/') {
            continue;
        }
        let dest = target.join(relative);
        let expected = entry.size();
        if std::fs::metadata(&dest).map(|meta| meta.len()).ok() == Some(expected) {
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
        // Write `.part` then rename: being killed midway leaves no wrong-length "complete" file.
        let partial = dest.with_extension("part");
        {
            let mut out = std::fs::File::create(&partial)
                .map_err(|error| format!("create {}: {error}", partial.display()))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|error| format!("extract {relative}: {error}"))?;
        }
        std::fs::rename(&partial, &dest).map_err(|error| format!("commit {relative}: {error}"))?;
        copied += 1;
    }
    if copied > 0 {
        log::info!(
            "[resources] materialized {copied} model file(s) into {}",
            target.display()
        );
    } else {
        log::warn!("[resources] no bundled models found in {}", apk.display());
    }
    Ok(())
}

/// Locates the APK: `HIFISHIFTER_ANDROID_APK` (debug/tests) first, then `base.apk` recognised
/// from `/proc/self/maps`. Returns `None` rather than guessing a possibly wrong path.
#[cfg(target_os = "android")]
fn android_apk_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("HIFISHIFTER_ANDROID_APK") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
    }
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    for line in maps.lines() {
        let Some(candidate) = line.split_whitespace().last() else {
            continue;
        };

        // Layout 1: APK embedded (`extractNativeLibs=false`); the mapped path is the APK itself.
        if let Some(index) = candidate.find("base.apk") {
            let path = PathBuf::from(&candidate[..index + "base.apk".len()]);
            if path.is_file() {
                return Some(path);
            }
            continue;
        }

        // Layout 2: extracted (`extractNativeLibs=true`); the package is in the same install
        // directory. Search a bounded number of levels upward only.
        if candidate.ends_with(".so") {
            let mut dir = std::path::Path::new(candidate).parent();
            for _ in 0..6 {
                let Some(current) = dir else { break };
                let apk = current.join("base.apk");
                if apk.is_file() {
                    return Some(apk);
                }
                dir = current.parent();
            }
        }
    }
    None
}
