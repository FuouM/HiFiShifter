//! Slim plugin-side diagnostics export: logs, build identity, runtime and host version.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/plugin_diagnostics.md

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Size cap of one log file in the package (same as the App side: a bloated log must not break
/// the export).
const LOG_SIZE_CAP: u64 = 32 * 1024 * 1024;

/// Default file name (with a local timestamp so repeated exports are distinguishable).
pub(super) fn default_file_name() -> String {
    format!(
        "HiFiShifter-plugin-diagnostics-{}.zip",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    )
}

/// Packs system_info.json + settings.json + logs/<name>. `system_info` is assembled by the caller
/// because host version and renderer diagnostics are only available on the UI thread.
pub(super) fn write_package(
    out: &Path,
    system_info: &serde_json::Value,
    settings: &serde_json::Value,
) -> Result<(), String> {
    // Flush before packing: the last lines may still sit in user-space buffers.
    crate::diagnostics::flush_writer_for_diagnostics();
    let file = std::fs::File::create(out).map_err(|e| format!("create zip failed: {e}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("system_info.json", options)
        .map_err(|e| format!("zip add system_info failed: {e}"))?;
    // Add the ARA capability reading at packing time: whether the host treats this as an ARA
    // plugin is hard to self-prove (REAPER uses the old draft ID and skips entry-level factory
    // queries), so the package carries the shared layer's handshake reading.
    let mut info_value = system_info.clone();
    if let Some(object) = info_value.as_object_mut() {
        object.insert(
            "logPolicy".to_owned(),
            hifishifter_kernel::log_policy::diagnostics_json(),
        );
        object.insert(
            "araDiscovery".to_owned(),
            crate::diagnostics::ara_discovery_json(),
        );
    }
    let info = serde_json::to_string_pretty(&info_value)
        .map_err(|e| format!("serialize system_info failed: {e}"))?;
    zip.write_all(info.as_bytes())
        .map_err(|e| format!("write system_info failed: {e}"))?;

    zip.start_file("log_policy.json", options)
        .map_err(|e| format!("zip add log_policy failed: {e}"))?;
    let policy_json =
        serde_json::to_string_pretty(&hifishifter_kernel::log_policy::diagnostics_json())
            .map_err(|e| format!("serialize log_policy failed: {e}"))?;
    zip.write_all(policy_json.as_bytes())
        .map_err(|e| format!("write log_policy failed: {e}"))?;

    zip.start_file("policy_changes.jsonl", options)
        .map_err(|e| format!("zip add policy_changes failed: {e}"))?;
    zip.write_all(hifishifter_kernel::log_policy::diagnostics_changes_jsonl().as_bytes())
        .map_err(|e| format!("write policy_changes failed: {e}"))?;

    zip.start_file("settings.json", options)
        .map_err(|e| format!("zip add settings failed: {e}"))?;
    let settings_json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("serialize settings failed: {e}"))?;
    zip.write_all(settings_json.as_bytes())
        .map_err(|e| format!("write settings failed: {e}"))?;

    // Logs: the plugin's own plugin-<format>-<host>.log with its rotated generations, plus the
    // App's hifishifter.log (if present) in the same directory; they share a directory (see
    // `diagnostics.rs`) and are usually read together.
    for path in log_files() {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if size > LOG_SIZE_CAP {
            crate::log_line(&format!(
                "[diagnostics] skipping oversized log file {name} ({size} bytes)"
            ));
            continue;
        }
        match std::fs::File::open(&path) {
            Ok(mut source) => {
                zip.start_file(format!("logs/{name}"), options)
                    .map_err(|e| format!("zip add {name} failed: {e}"))?;
                // Stream it: a log can be several MB and is not worth reading whole into memory.
                std::io::copy(&mut source, &mut zip)
                    .map_err(|e| format!("write {name} failed: {e}"))?;
            }
            Err(error) => crate::log_line(&format!(
                "[diagnostics] failed to read log file {name}: {error}"
            )),
        }
    }

    zip.finish()
        .map_err(|e| format!("finish zip failed: {e}"))?;
    Ok(())
}

/// Log files for the package: this plugin's current file and rotations, plus the App's
/// `hifishifter.log` and rotations in the same directory. Rotation names come from
/// `kernel::logfile`; missing files are skipped.
fn log_files() -> Vec<PathBuf> {
    let plugin = crate::diagnostics::log_file();
    let mut files = hifishifter_kernel::logfile::rotated_files(&plugin);
    if let Some(dir) = crate::diagnostics::log_directory().parent() {
        let app = dir.join("hifishifter.log");
        files.extend(hifishifter_kernel::logfile::rotated_files(&app));
    }
    files.retain(|path| path.is_file());
    files.sort();
    files.dedup();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The package must read back system_info / settings / log entries; reopening the archive is
    /// the only proof (zip writing often fails as "name right, content not on disk").
    #[test]
    fn the_package_contains_the_report_and_the_logs() {
        let dir = std::env::temp_dir().join(format!("hfs-diag-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("package.zip");
        write_package(
            &out,
            &serde_json::json!({"product": "HiFiShifter VST3 / ARA plugin"}),
            &serde_json::json!({"ui": {"locale": "zh-CN"}}),
        )
        .unwrap();

        let file = std::fs::File::open(&out).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names = (0..archive.len())
            // Since zip 9 `name()` returns `Result<Cow<str>, ZipError>`.
            .map(|index| {
                archive
                    .by_index(index)
                    .unwrap()
                    .name()
                    .expect("entry name decodes")
                    .into_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        assert!(names.contains(&"system_info.json".to_owned()), "{names:?}");
        assert!(names.contains(&"settings.json".to_owned()), "{names:?}");
        assert!(names.contains(&"log_policy.json".to_owned()), "{names:?}");
        assert!(
            names.contains(&"policy_changes.jsonl".to_owned()),
            "{names:?}"
        );

        let mut info = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("system_info.json").unwrap(), &mut info)
            .unwrap();
        assert!(info.contains("HiFiShifter VST3 / ARA plugin"), "{info}");
        // The ARA capability reading explains why a host did not use ARA; it must be exported.
        assert!(info.contains("araDiscovery"), "{info}");
        assert!(info.contains("factoryQueriedByHost"), "{info}");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The default name carries a timestamp so two exports do not overwrite each other.
    #[test]
    fn the_default_name_carries_a_timestamp() {
        let name = default_file_name();
        assert!(name.starts_with("HiFiShifter-plugin-diagnostics-"));
        assert!(name.ends_with(".zip"));
        assert!(name.len() > "HiFiShifter-plugin-diagnostics-.zip".len() + 8);
    }
}
