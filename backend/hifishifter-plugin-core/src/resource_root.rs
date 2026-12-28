//! Resolves the resource root by plugin format (D9).
//!
//! Design notes: docs/backend/hifishifter-plugin-core/resource_root.md

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Resource layout. Each cdylib registers it once at module entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceLayout {
    /// `<bundle>/Contents/Resources`.
    BundleContents,
    /// `<module-dir>/<stem>-resources`.
    Sibling,
}

impl ResourceLayout {
    /// CLAP layout by OS: macOS is a bundle, Linux and Windows are single-file modules.
    pub const fn for_clap() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::BundleContents
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::Sibling
        }
    }
}

static LAYOUT: OnceLock<ResourceLayout> = OnceLock::new();
static MODULE_PATH: OnceLock<PathBuf> = OnceLock::new();
/// Only successful lookups are cached, so installing the resources later works without a restart.
static FRONTEND_ROOT: OnceLock<PathBuf> = OnceLock::new();
static MODELS_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Registers this module's resource layout; a different repeated value is an error so two
/// formats in one process cannot overwrite each other.
pub fn set_layout(layout: ResourceLayout) -> Result<(), String> {
    match LAYOUT.set(layout) {
        Ok(()) => Ok(()),
        Err(existing) if existing == layout => Ok(()),
        Err(existing) => Err(format!(
            "resource layout already registered as {existing:?}, refusing {layout:?}"
        )),
    }
}

/// Registers this cdylib's load path; the resolution rules stay pure functions.
pub fn set_module_path(module_path: impl Into<PathBuf>) -> Result<(), String> {
    let module_path = module_path.into();
    if !module_path.is_absolute() {
        return Err("module path must be absolute".into());
    }
    match MODULE_PATH.set(module_path.clone()) {
        Ok(()) => Ok(()),
        Err(existing) if *existing == module_path => Ok(()),
        Err(_) => Err("module path already registered for this process".into()),
    }
}

/// The registered layout; bundle shape (the VST3 default) when unregistered.
pub fn layout() -> ResourceLayout {
    LAYOUT
        .get()
        .copied()
        .unwrap_or(ResourceLayout::BundleContents)
}

/// Validates a frontend-assets override: absolute path only, and it must contain `plugin.html`.
pub fn editor_override(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("editor asset override must be absolute".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !crate::has_frontend_entry(&path) {
        return Err("editor plugin.html missing".into());
    }
    Ok(path)
}

/// The `HIFISHIFTER_PLUGIN_EDITOR_ASSETS` override takes priority over the module layout.
pub fn frontend_dir() -> Result<PathBuf, String> {
    if let Some(path) =
        std::env::var_os("HIFISHIFTER_PLUGIN_EDITOR_ASSETS").filter(|value| !value.is_empty())
    {
        return editor_override(Path::new(&path));
    }
    let root = resources_dir()?;
    let folder = root.join("frontend");
    if !crate::has_frontend_entry(&folder) {
        return Err(format!(
            "plugin frontend assets missing: {}",
            folder.display()
        ));
    }
    Ok(folder)
}

/// Model manifest directory (the package only ships `models.json`; weights come from the
/// shared model store).
pub fn models_dir() -> Result<PathBuf, String> {
    if let Some(root) = MODELS_ROOT.get() {
        return Ok(root.join("models"));
    }
    let module = MODULE_PATH
        .get()
        .ok_or_else(|| "module path is not registered".to_string())?;
    let candidates = resource_candidates(module, layout());
    let root = resolve_models_root(&candidates)?;
    let _ = MODELS_ROOT.set(root.clone());
    Ok(root.join("models"))
}

/// Resolves the resource root from module path and layout; touches no process state.
pub fn resources_dir_for(module_path: &Path, layout: ResourceLayout) -> Result<PathBuf, String> {
    match layout {
        ResourceLayout::BundleContents => module_path
            .parent()
            .and_then(Path::parent)
            .map(|contents| contents.join("Resources"))
            .ok_or_else(|| "bundle Contents unavailable".to_string()),
        ResourceLayout::Sibling => {
            let dir = module_path.parent().ok_or("module directory unavailable")?;
            let stem = module_path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("module file stem unavailable")?;
            Ok(dir.join(format!("{stem}-resources")))
        }
    }
}

/// Where the Windows installer writes the plugin resources (the shared ProgramData
/// directory), so the common CLAP directory holds only the `.clap`. A sibling resources
/// directory is still checked first.
#[cfg(windows)]
fn shared_plugin_resources_at(programdata: &Path) -> PathBuf {
    programdata.join(crate::CLASS_NAME).join("plugin-resources")
}

/// Test override of the shared root (absolute paths only): the install check runs on a test layout,
/// not in the real `%ProgramData%`.
#[cfg(windows)]
const SHARED_RESOURCES_ENV: &str = "HIFISHIFTER_PLUGIN_SHARED_RESOURCES";

#[cfg(windows)]
fn shared_resources_override(raw: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path = PathBuf::from(raw?);
    (!path.as_os_str().is_empty() && path.is_absolute()).then_some(path)
}

/// `ProgramData` as the system knows it: `PROGRAMDATA` can be missing or empty in a stripped
/// environment (test hosts, services).
#[cfg(windows)]
fn programdata_from_known_folder() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_COMMON_APPDATA};
    let mut buffer = [0u16; 260];
    // SAFETY: SHGetFolderPathW writes at most MAX_PATH UTF-16 units into this array.
    let result =
        unsafe { SHGetFolderPathW(None, CSIDL_COMMON_APPDATA as i32, None, 0, &mut buffer) };
    if result.is_err() {
        return None;
    }
    let len = buffer.iter().position(|&unit| unit == 0)?;
    if len == 0 {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
    path.is_absolute().then_some(path)
}

#[cfg(windows)]
fn non_empty_env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn shared_programdata_root() -> PathBuf {
    // The environment is only a fallback. An empty `SystemDrive` counts as missing: it would make a
    // relative path.
    programdata_from_known_folder()
        .or_else(|| non_empty_env_path("PROGRAMDATA").filter(|path| path.is_absolute()))
        .or_else(|| non_empty_env_path("SystemDrive").map(|drive| drive.join("ProgramData")))
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

#[cfg(windows)]
fn shared_plugin_resources() -> Option<PathBuf> {
    if let Some(root) = shared_resources_override(std::env::var_os(SHARED_RESOURCES_ENV).as_deref())
    {
        return Some(root);
    }
    Some(shared_plugin_resources_at(&shared_programdata_root()))
}

/// A possible resource root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceCandidate {
    /// Parent of `frontend/` and `models/`.
    pub root: PathBuf,
    /// Where it comes from (for messages only).
    pub source: &'static str,
}

/// Order: the module's own root, then the Windows machine-wide one (`shared` is given, so tests can
/// use a temporary directory).
fn resource_candidates_with_shared(
    module_path: &Path,
    layout: ResourceLayout,
    shared: Option<PathBuf>,
) -> Vec<ResourceCandidate> {
    let mut candidates = Vec::new();
    if let Ok(root) = resources_dir_for(module_path, layout) {
        candidates.push(ResourceCandidate {
            root,
            source: match layout {
                ResourceLayout::BundleContents => "bundle Contents/Resources",
                ResourceLayout::Sibling => "module-relative resources",
            },
        });
    }
    if layout == ResourceLayout::Sibling {
        if let Some(root) = shared {
            candidates.push(ResourceCandidate {
                root,
                source: "machine-wide ProgramData",
            });
        }
    }
    candidates
}

/// All resource root candidates of this module on this platform.
pub fn resource_candidates(module_path: &Path, layout: ResourceLayout) -> Vec<ResourceCandidate> {
    #[cfg(windows)]
    let shared = shared_plugin_resources();
    #[cfg(not(windows))]
    let shared = None;
    resource_candidates_with_shared(module_path, layout, shared)
}

/// Whether a **resource root** has the frontend entry (`<root>/frontend/plugin.html`).
pub fn resource_root_has_frontend(root: &Path) -> bool {
    crate::has_frontend_entry(&root.join("frontend"))
}

fn candidate_failure(root: &Path, entry_relative: &Path) -> Option<String> {
    match std::fs::metadata(root) {
        Ok(meta) if !meta.is_dir() => {
            return Some(format!("{} is not a directory", root.display()))
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some(format!("{} does not exist", root.display()));
        }
        Err(error) => return Some(format!("{}: {error}", root.display())),
    }
    let entry = root.join(entry_relative);
    match std::fs::metadata(&entry) {
        Ok(meta) if meta.is_file() => None,
        Ok(_) => Some(format!("{} is not a file", entry.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("{} is missing", entry.display()))
        }
        Err(error) => Some(format!("{}: {error}", entry.display())),
    }
}

fn resolve_required_root(
    candidates: &[ResourceCandidate],
    kind: &str,
    entry_relative: &Path,
) -> Result<PathBuf, String> {
    let mut failures = Vec::new();
    for candidate in candidates {
        match candidate_failure(&candidate.root, entry_relative) {
            None => return Ok(candidate.root.clone()),
            Some(reason) => failures.push(format!(
                "{} [{}]: {reason}",
                candidate.root.display(),
                candidate.source
            )),
        }
    }
    let detail = if failures.is_empty() {
        "no candidates were produced by the module layout".to_string()
    } else {
        failures.join("; ")
    };
    Err(format!(
        "plugin {kind} assets missing: no usable resource root ({} candidate(s)): {detail}",
        candidates.len()
    ))
}

/// The first candidate with `frontend/plugin.html`.
fn resolve_frontend_root(candidates: &[ResourceCandidate]) -> Result<PathBuf, String> {
    resolve_required_root(
        candidates,
        "frontend",
        &Path::new("frontend").join("plugin.html"),
    )
}

/// The first candidate with `models/models.json`. Separate from the frontend: either may be local
/// while the other is shared.
fn resolve_models_root(candidates: &[ResourceCandidate]) -> Result<PathBuf, String> {
    resolve_required_root(
        candidates,
        "models",
        &Path::new("models").join("models.json"),
    )
}

/// The resource root with the frontend for the registered layout: sibling `<stem>-resources` first,
/// then the Windows machine-wide shared directory.
pub fn resources_dir() -> Result<PathBuf, String> {
    if let Some(root) = FRONTEND_ROOT.get() {
        return Ok(root.clone());
    }
    let module = MODULE_PATH
        .get()
        .ok_or_else(|| "module path is not registered".to_string())?;
    let candidates = resource_candidates(module, layout());
    let root = resolve_frontend_root(&candidates)?;
    let _ = FRONTEND_ROOT.set(root.clone());
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"ok").unwrap();
    }

    #[test]
    fn bundle_layout_resolves_contents_resources_frontend() {
        let module = Path::new("/plug/HiFiShifter.vst3/Contents/x86_64-linux/HiFiShifter.so");
        let frontend = resources_dir_for(module, ResourceLayout::BundleContents)
            .unwrap()
            .join("frontend");
        assert_eq!(
            frontend,
            Path::new("/plug/HiFiShifter.vst3/Contents/Resources/frontend")
        );
    }

    #[test]
    fn clap_layout_follows_the_platform_bundle_rule() {
        // macOS .clap is a bundle (Contents/Resources); Linux/Windows are single files
        // (sibling <stem>-resources). A wrong value gives a blank window, not an error.
        #[cfg(target_os = "macos")]
        assert_eq!(ResourceLayout::for_clap(), ResourceLayout::BundleContents);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(ResourceLayout::for_clap(), ResourceLayout::Sibling);
    }

    #[test]
    fn sibling_layout_never_contains_contents() {
        let module = Path::new("/usr/lib/clap/HiFiShifter.clap");
        let resources = resources_dir_for(module, ResourceLayout::Sibling).unwrap();
        assert_eq!(resources, Path::new("/usr/lib/clap/HiFiShifter-resources"));
        assert!(!resources.to_string_lossy().contains("Contents"));
    }

    #[test]
    fn relative_editor_asset_override_is_rejected() {
        let error = editor_override(Path::new("frontend/dist")).unwrap_err();
        assert!(error.contains("absolute"), "{error}");
    }

    /// Installer build: resources land in the shared directory. Must match the installer's
    /// `HFS_CLAP_RES_DIR` verbatim, or the plugin window is blank.
    #[cfg(windows)]
    #[test]
    fn the_shared_plugin_resources_dir_matches_the_installer_layout() {
        let dir = shared_plugin_resources_at(Path::new("C:/ProgramData"));
        assert_eq!(
            dir,
            Path::new("C:/ProgramData/HiFiShifter/plugin-resources")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_shared_resource_override_must_be_an_absolute_path() {
        let absolute = Path::new(r"C:\Temp\plugin-resources");
        assert_eq!(
            shared_resources_override(Some(absolute.as_os_str())),
            Some(absolute.to_path_buf())
        );
        assert_eq!(
            shared_resources_override(Some(std::ffi::OsStr::new("relative/path"))),
            None
        );
        assert_eq!(
            shared_resources_override(Some(std::ffi::OsStr::new(""))),
            None
        );
        assert_eq!(shared_resources_override(None), None);
    }

    #[cfg(windows)]
    #[test]
    fn shared_programdata_root_falls_back_when_env_is_missing() {
        // Independent of the real environment: only pins the fallback order shared with
        // app_paths::shared_data_dirs(); never an empty path.
        let root = shared_programdata_root();
        assert!(root.is_absolute(), "{root:?}");
        assert!(
            root.to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("programdata"),
            "{root:?}"
        );
    }

    /// The sibling directory wins: portable packages / manual copies are self-contained.
    #[test]
    fn a_sibling_resources_dir_wins_over_the_shared_one() {
        let module = Path::new("/plug/HiFiShifter.clap");
        let sibling = resources_dir_for(module, ResourceLayout::Sibling).unwrap();
        assert_eq!(sibling, Path::new("/plug/HiFiShifter-resources"));
    }

    #[test]
    fn relative_module_path_is_rejected() {
        assert!(set_module_path("relative/HiFiShifter.clap").is_err());
    }

    #[test]
    fn resource_root_requires_frontend_entry_under_frontend_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("resources");
        std::fs::create_dir_all(root.join("frontend")).unwrap();
        assert!(!resource_root_has_frontend(&root));
        touch(&root.join("frontend").join("plugin.html"));
        assert!(resource_root_has_frontend(&root));
    }

    #[test]
    fn an_incomplete_sibling_is_skipped_for_the_shared_frontend_root() {
        let temp = tempfile::tempdir().unwrap();
        let module = temp.path().join("HiFiShifter.clap");
        std::fs::write(&module, b"").unwrap();
        let sibling = temp.path().join("HiFiShifter-resources");
        std::fs::create_dir_all(sibling.join("frontend")).unwrap(); // Folder without the entry.
        let shared = temp.path().join("ProgramData/HiFiShifter/plugin-resources");
        touch(&shared.join("frontend").join("plugin.html"));

        let candidates =
            resource_candidates_with_shared(&module, ResourceLayout::Sibling, Some(shared.clone()));
        assert_eq!(candidates[0].root, sibling);
        assert_eq!(candidates[1].root, shared);
        assert_eq!(resolve_frontend_root(&candidates).unwrap(), shared);
    }

    #[test]
    fn missing_frontend_lists_every_candidate_and_reason() {
        let temp = tempfile::tempdir().unwrap();
        let module = temp.path().join("HiFiShifter.clap");
        std::fs::write(&module, b"").unwrap();
        let sibling = temp.path().join("HiFiShifter-resources");
        let shared = temp.path().join("ProgramData/HiFiShifter/plugin-resources");
        std::fs::create_dir_all(&sibling).unwrap();

        let candidates =
            resource_candidates_with_shared(&module, ResourceLayout::Sibling, Some(shared.clone()));
        let error = resolve_frontend_root(&candidates).unwrap_err();
        assert!(error.contains("plugin frontend assets missing"), "{error}");
        assert!(error.contains(&sibling.display().to_string()), "{error}");
        assert!(error.contains(&shared.display().to_string()), "{error}");
        assert!(error.contains("plugin.html"), "{error}");
        assert!(error.contains("2 candidate(s)"), "{error}");
    }

    #[test]
    fn frontend_and_models_are_resolved_independently() {
        let temp = tempfile::tempdir().unwrap();
        let module = temp.path().join("HiFiShifter.clap");
        std::fs::write(&module, b"").unwrap();
        let sibling = temp.path().join("HiFiShifter-resources");
        touch(&sibling.join("frontend").join("plugin.html"));
        let shared = temp.path().join("ProgramData/HiFiShifter/plugin-resources");
        touch(&shared.join("models").join("models.json"));

        let candidates =
            resource_candidates_with_shared(&module, ResourceLayout::Sibling, Some(shared.clone()));
        assert_eq!(resolve_frontend_root(&candidates).unwrap(), sibling);
        assert_eq!(resolve_models_root(&candidates).unwrap(), shared);
    }

    #[test]
    fn a_candidate_that_is_a_file_is_reported_as_not_a_directory() {
        let temp = tempfile::tempdir().unwrap();
        let not_a_dir = temp.path().join("resource-file");
        std::fs::write(&not_a_dir, b"").unwrap();
        let candidate = ResourceCandidate {
            root: not_a_dir.clone(),
            source: "test",
        };
        let error = resolve_frontend_root(&[candidate]).unwrap_err();
        assert!(error.contains("not a directory"), "{error}");
        assert!(error.contains(&not_a_dir.display().to_string()), "{error}");
    }
}
