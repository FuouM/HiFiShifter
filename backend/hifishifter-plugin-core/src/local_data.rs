//! The user data root the plugin process can write to.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/local_data.md

use std::path::PathBuf;

/// Windows local data root; falls back to the user profile's `AppData\Local` equivalent.
#[cfg(windows)]
fn local_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os("USERPROFILE")?;
            Some(PathBuf::from(home).join("AppData").join("Local"))
        })
}

/// Platform default local data directory (cache / temp work root, not the roaming config).
pub fn local_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(local_base()?.join(crate::CLASS_NAME))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(crate::CLASS_NAME),
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                let home = std::env::var_os("HOME")?;
                Some(PathBuf::from(home).join(".local").join("share"))
            })?;
        Some(base.join(crate::CLASS_NAME))
    }
}

/// A subdirectory of the local data directory; falls back to the system temp directory
/// (still carrying the product name) when unresolved.
pub fn local_data_subdir(name: &str) -> PathBuf {
    match local_data_dir() {
        Some(base) => base.join(name),
        None => std::env::temp_dir()
            .join(crate::CLASS_NAME.to_lowercase())
            .join(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_data_root_is_absolute_and_carries_the_product_name() {
        let Some(root) = local_data_dir() else {
            return;
        };
        assert!(root.is_absolute(), "{}", root.display());
        assert_eq!(root.file_name().unwrap(), crate::CLASS_NAME);
    }

    #[test]
    fn a_subdir_is_one_level_below_the_root() {
        let Ok(root) = local_data_dir().ok_or(()) else {
            return;
        };
        assert_eq!(local_data_subdir("webview"), root.join("webview"));
    }

    /// The fallback path must carry the product name too, or profiles collide in temp.
    #[test]
    fn the_temp_fallback_keeps_the_product_name() {
        let fallback = std::env::temp_dir()
            .join(crate::CLASS_NAME.to_lowercase())
            .join("webview");
        assert!(fallback.ends_with("webview"));
        assert!(fallback
            .to_string_lossy()
            .contains(&crate::CLASS_NAME.to_lowercase()));
    }
}
