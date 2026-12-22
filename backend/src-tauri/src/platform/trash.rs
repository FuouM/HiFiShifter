//! Delete semantics facade: recycle bin / permanent delete.
//!
//! Design notes: docs/backend/src-tauri/platform/trash.md

use std::path::Path;

/// Moves a path to the system trash; permanent delete on mobile.
///
/// The caller must already have confirmed with the user; this function does not ask again.
pub fn delete(path: &Path) -> std::io::Result<()> {
    #[cfg(desktop)]
    let result = {
        // The `trash` crate handles the three platforms' trash integration.
        trash::delete(path).map_err(|error| std::io::Error::other(error.to_string()))
    };
    #[cfg(not(desktop))]
    let result = {
        log::warn!(
            "[trash] no system trash on this surface; permanently deleting {}",
            path.display()
        );
        if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    };
    result
}

/// Whether this surface has a recoverable delete (the frontend picks its wording from it).
pub fn is_recoverable() -> bool {
    !crate::platform::is_mobile()
}
