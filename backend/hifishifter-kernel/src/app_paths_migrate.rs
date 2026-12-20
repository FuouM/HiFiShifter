//! One-time migration from the historical layout to the v2 layout.
//!
//! Design notes: docs/backend/hifishifter-kernel/app_paths_migrate.md

use crate::app_paths::{self, LegacyRoot};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Migration lock directory name (in the system temp directory: it must NOT live under the
/// new root, or it would create the new root early and trigger the "both exist" criterion).
const LOCK_DIR_NAME: &str = "hifishifter-layout-v2.migrating";

const LOCK_WAIT: Duration = Duration::from_secs(2);

const LOCK_STALE_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MigrationOutcome {
    #[default]
    AlreadyDone,
    NothingToMigrate,
    Migrated,
    /// Partly moved; some old roots were skipped ("both exist") or failed (retried next start).
    PartiallyMigrated,
    SkippedBothExist,
    SkippedLocked,
    Unavailable,
}

impl MigrationOutcome {
    pub fn is_noteworthy(self) -> bool {
        !matches!(self, Self::AlreadyDone | Self::NothingToMigrate)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyDone => "already-done",
            Self::NothingToMigrate => "nothing-to-migrate",
            Self::Migrated => "migrated",
            Self::PartiallyMigrated => "partially-migrated",
            Self::SkippedBothExist => "skipped-both-exist",
            Self::SkippedLocked => "skipped-locked",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Debug, Default)]
pub struct MigrationReport {
    pub outcome: MigrationOutcome,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub skipped_both_exist: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

impl MigrationReport {
    fn new(outcome: MigrationOutcome) -> Self {
        Self {
            outcome,
            ..Self::default()
        }
    }

    pub fn log_summary(&self, host: &str) {
        if !self.outcome.is_noteworthy() {
            log::debug!(
                "[layout] {host}: {} (moved={}, skipped={}, failed={})",
                self.outcome.as_str(),
                self.moved.len(),
                self.skipped_both_exist.len(),
                self.failed.len()
            );
            return;
        }
        log::info!(
            "[layout] {host}: {} (moved={}, skipped={}, failed={})",
            self.outcome.as_str(),
            self.moved.len(),
            self.skipped_both_exist.len(),
            self.failed.len()
        );
        for (from, to) in &self.moved {
            log::info!("[layout] moved {} -> {}", from.display(), to.display());
        }
        for path in &self.skipped_both_exist {
            log::warn!(
                "[layout] both the legacy and the current directory exist, left untouched: {}",
                path.display()
            );
        }
        for (path, reason) in &self.failed {
            log::warn!("[layout] failed to migrate {}: {reason}", path.display());
        }
    }
}

/// Runs (or confirms) the v2 layout migration. **Idempotent**; call it unconditionally at
/// every startup. It MUST be the earliest call in both hosts (before log initialization and
/// any settings access): log init creates `HiFiShifter\logs`, and if it ran first the old log
/// directory would be judged "both exist".
pub fn ensure_layout_v2() -> MigrationReport {
    let Some(local_root) = app_paths::local_data_dir() else {
        return MigrationReport::new(MigrationOutcome::Unavailable);
    };
    let marker = local_root.join(app_paths::LAYOUT_MARKER);
    let lock = std::env::temp_dir().join(LOCK_DIR_NAME);
    run_migration(&app_paths::legacy_roots(), &marker, &lock)
}

/// The **pure** implementation: roots, marker and lock are supplied by the caller (tests use
/// temporary directories).
fn run_migration(roots: &[LegacyRoot], marker: &Path, lock: &Path) -> MigrationReport {
    if marker.exists() {
        return MigrationReport::new(MigrationOutcome::AlreadyDone);
    }

    let Some(_guard) = LockGuard::acquire(lock) else {
        // Another host is moving: wait for its marker; give up rather than block startup.
        let outcome = if wait_for_marker(marker, LOCK_WAIT) {
            MigrationOutcome::AlreadyDone
        } else {
            MigrationOutcome::SkippedLocked
        };
        return MigrationReport::new(outcome);
    };

    // Re-check after taking the lock: the previous holder may just have written the marker.
    if marker.exists() {
        return MigrationReport::new(MigrationOutcome::AlreadyDone);
    }

    let mut report = MigrationReport::default();
    let pending: Vec<&LegacyRoot> = roots
        .iter()
        .filter(|root| has_content(&root.from))
        .collect();

    if pending.is_empty() {
        // New user: write the marker to skip probing on later starts.
        write_marker(marker);
        report.outcome = MigrationOutcome::NothingToMigrate;
        return report;
    }

    for root in pending {
        match migrate_root(root) {
            RootOutcome::Moved => report.moved.push((root.from.clone(), root.to.clone())),
            RootOutcome::BothExist => report.skipped_both_exist.push(root.from.clone()),
            RootOutcome::Failed(reason) => report.failed.push((root.from.clone(), reason)),
        }
    }

    report.outcome = if report.failed.is_empty() && report.skipped_both_exist.is_empty() {
        // All succeeded: write the marker; later starts are AlreadyDone.
        write_marker(marker);
        MigrationOutcome::Migrated
    } else if report.moved.is_empty() && report.failed.is_empty() {
        MigrationOutcome::SkippedBothExist
    } else {
        MigrationOutcome::PartiallyMigrated
    };
    report
}

enum RootOutcome {
    Moved,
    BothExist,
    Failed(String),
}

fn migrate_root(root: &LegacyRoot) -> RootOutcome {
    // The new root already has content: never merge.
    if has_content(&root.to) {
        return RootOutcome::BothExist;
    }
    // The new root exists but is empty (e.g. just created by log init): rename may replace it.
    if root.to.exists() && std::fs::remove_dir(&root.to).is_err() {
        return RootOutcome::BothExist;
    }

    match move_tree(&root.from, &root.to) {
        Ok(()) => {
            apply_redirects(root);
            RootOutcome::Moved
        }
        Err(reason) => RootOutcome::Failed(reason),
    }
}

/// Redirects children inside the root (cache split). On failure they are simply deleted:
/// they are derived data (waveform peaks, rendered PCM) and failing startup over a cache move
/// is unacceptable.
fn apply_redirects(root: &LegacyRoot) {
    for (name, dest) in &root.redirects {
        let source = root.to.join(name);
        if !source.exists() {
            continue;
        }
        if dest.exists() {
            // The target cache exists: discard the old one (mixing the two would be wrong).
            let _ = std::fs::remove_dir_all(&source);
            continue;
        }
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::rename(&source, dest).is_err() {
            log::warn!(
                "[layout] could not move cache {} -> {}; discarding it (it is rebuilt on demand)",
                source.display(),
                dest.display()
            );
            let _ = std::fs::remove_dir_all(&source);
        }
    }
}

/// Moves the whole tree `from` to `to`: same-volume rename first (atomic, instant), else copy
/// file by file, then delete the old tree.
fn move_tree(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            copy_tree(from, to).map_err(|copy_error| {
                format!("rename failed ({rename_error}); copy fallback failed: {copy_error}")
            })?;
            remove_tree(from)
        }
    }
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            copy_tree(&source, &destination)?;
        } else {
            std::fs::copy(&source, &destination).map_err(|e| {
                format!(
                    "copy {} -> {}: {e}",
                    source.display(),
                    destination.display()
                )
            })?;
        }
    }
    Ok(())
}

fn remove_tree(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        // Files in the old tree may be open elsewhere: the copy is complete, so leftovers are
        // harmless; log only.
        Err(error) => {
            log::warn!(
                "[layout] copied {} but could not remove the old tree: {error}",
                path.display()
            );
            Ok(())
        }
    }
}

/// Whether the directory exists and is **non-empty**: log init and Tauri create empty new
/// roots early, and treating those as data would block migration forever.
fn has_content(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

fn write_marker(marker: &Path) {
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "from": app_paths::LEGACY_IDENTIFIER,
        "at": chrono::Local::now().to_rfc3339(),
    });
    if let Err(error) = std::fs::write(marker, payload.to_string()) {
        log::warn!(
            "[layout] could not write the migration marker {}: {error}",
            marker.display()
        );
    }
}

fn wait_for_marker(marker: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if marker.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    marker.exists()
}

struct LockGuard(PathBuf);

impl LockGuard {
    fn acquire(path: &Path) -> Option<Self> {
        for _ in 0..2 {
            match std::fs::create_dir(path) {
                Ok(()) => return Some(Self(path.to_path_buf())),
                Err(_) => {
                    // Crash leftover: older than LOCK_STALE_AFTER = stale; delete and retry.
                    let stale = std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .map(|age| age > LOCK_STALE_AFTER)
                        .unwrap_or(false);
                    if !stale {
                        return None;
                    }
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
        None
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests;
