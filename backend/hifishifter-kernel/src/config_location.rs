//! User config directory resolution: the standalone app and the ARA plugin must land in the
//! **same directory**. Only forwards to [crate::app_paths].
//!
//! Design notes: docs/backend/hifishifter-kernel/config_location.md

use std::path::{Path, PathBuf};

pub use crate::app_paths::CONFIG_DIR_ENV;

/// Platform default config directory; `None` when unknown (no panic: unsavable settings must
/// not keep the host from starting).
pub fn default_config_dir() -> Option<PathBuf> {
    crate::app_paths::config_dir()
}

pub fn resolve(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    crate::app_paths::config_dir()
}

pub fn resolve_and_create(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let dir = resolve(explicit).ok_or("user config directory is unavailable on this platform")?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create config dir {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Platform default **local** data directory (caches / temporary work files), separate from
/// the roaming config directory; see [crate::app_paths::local_data_dir].
pub fn default_local_data_dir() -> Option<PathBuf> {
    crate::app_paths::local_data_dir()
}

/// A sub-directory of the local data directory; falls back to the system temp directory when
/// unresolvable.
pub fn local_data_subdir(name: &str) -> PathBuf {
    crate::app_paths::local_data_subdir(name)
}

/// Platform default **shared** data directory (the installer-owned location on macOS/Linux);
/// see [crate::app_paths::shared_data_dir] and [crate::model_store].
pub fn default_shared_data_dir() -> Option<PathBuf> {
    crate::app_paths::shared_data_dir()
}

pub fn shared_data_subdir(name: &str) -> Option<PathBuf> {
    crate::app_paths::shared_data_subdir(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `HIFISHIFTER_CONFIG_DIR` is process-global and cargo runs cases in parallel; cases that
    /// touch it take this lock (one shared by the whole crate, see `crate::test_env`).
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::test_env::guard()
    }

    #[test]
    fn explicit_path_wins_over_the_environment() {
        let _guard = env_guard();
        let explicit = PathBuf::from("C:/explicit/config");
        std::env::set_var(CONFIG_DIR_ENV, "C:/from-env/config");
        let resolved = resolve(Some(&explicit));
        std::env::remove_var(CONFIG_DIR_ENV);
        assert_eq!(resolved, Some(explicit));
    }

    #[test]
    fn environment_overrides_the_platform_default() {
        let _guard = env_guard();
        let override_dir = std::env::temp_dir().join("hfs-config-location-test");
        std::env::set_var(CONFIG_DIR_ENV, &override_dir);
        let resolved = resolve(None);
        std::env::remove_var(CONFIG_DIR_ENV);
        assert_eq!(resolved, Some(override_dir));
    }

    #[test]
    fn a_blank_environment_value_falls_through() {
        let _guard = env_guard();
        std::env::set_var(CONFIG_DIR_ENV, "   ");
        let resolved = resolve(None);
        std::env::remove_var(CONFIG_DIR_ENV);
        assert_ne!(resolved, Some(PathBuf::new()));
        assert_eq!(resolved, crate::app_paths::config_dir());
    }

    /// The platform default must end with the product directory name; a wrong level would
    /// split the two hosts.
    #[test]
    fn the_platform_default_names_the_product() {
        let Some(dir) = default_config_dir() else {
            // Without HOME/APPDATA nothing can be decided; skip.
            return;
        };
        assert!(
            dir.ends_with(crate::app_paths::PRODUCT_DIR),
            "配置目录 {dir:?} 不再以 {} 收尾，插件会与 App 分家",
            crate::app_paths::PRODUCT_DIR
        );
        // The historical identifier level must be gone (the point of the v2 layout).
        assert!(
            !dir.to_string_lossy()
                .contains(crate::app_paths::LEGACY_IDENTIFIER),
            "配置目录 {dir:?} 仍带着历史 identifier 一层"
        );
    }

    #[test]
    fn resolve_and_create_creates_the_directory() {
        let dir = std::env::temp_dir().join(format!("hfs-config-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let created = resolve_and_create(Some(&dir)).expect("create config dir");
        assert!(created.is_dir());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The app and the plugin must resolve the **same** directory. Pins the forwarding: as long
    /// as `config_location` only forwards, the two sides cannot diverge.
    #[test]
    fn the_app_and_the_plugin_resolve_the_same_directory() {
        assert_eq!(default_config_dir(), crate::app_paths::config_dir());
        assert_eq!(
            crate::logfile::log_dir(),
            crate::app_paths::log_dir(),
            "日志目录也必须由同一个根算出来（两个宿主写进同一目录）"
        );
    }
}
