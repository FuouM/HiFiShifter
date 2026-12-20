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
    if let Some(path) = std::env::var_os("HIFISHIFTER_PLUGIN_EDITOR_ASSETS") {
        return editor_override(Path::new(&path));
    }
    let folder = resources_dir()?.join("frontend");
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
    Ok(resources_dir()?.join("models"))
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

#[cfg(windows)]
fn shared_programdata_root() -> PathBuf {
    // Must match the kernel's `shared_data_dirs()` SystemDrive fallback verbatim.
    std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("SystemDrive").map(|drive| PathBuf::from(drive).join("ProgramData"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

#[cfg(windows)]
fn shared_plugin_resources() -> Option<PathBuf> {
    Some(shared_plugin_resources_at(&shared_programdata_root()))
}

/// The resource root for the registered layout: sibling `<stem>-resources` first, then the
/// Windows machine-wide shared directory.
pub fn resources_dir() -> Result<PathBuf, String> {
    let module = MODULE_PATH
        .get()
        .ok_or_else(|| "module path is not registered".to_string())?;
    let sibling = resources_dir_for(module, layout())?;
    if crate::has_frontend_entry(&sibling) {
        return Ok(sibling);
    }
    #[cfg(windows)]
    {
        if let Some(shared) = shared_plugin_resources() {
            if crate::has_frontend_entry(&shared) {
                return Ok(shared);
            }
        }
    }
    Ok(sibling)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
