//! Attribution and counting of sweep failures: a pure module that ordinary unit tests can cover.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/sweep_reason.md

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Outcome of one removal attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    /// The directory is gone (removed, or never there).
    Reclaimed,
    /// The directory is in use (WebView2 still has files open). Retried next round.
    Busy,
    /// Permission denied. Retrying will not help.
    Denied,
    /// Path too long.
    PathTooLong,
    /// Any other I/O error, with the raw OS error code.
    Other(i32),
}

impl Removal {
    /// Stable short name for logs and summaries.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reclaimed => "reclaimed",
            Self::Busy => "busy",
            Self::Denied => "denied",
            Self::PathTooLong => "path-too-long",
            Self::Other(_) => "other",
        }
    }

    /// Detail in parentheses: `busy` / `other (os error 1234)`.
    pub(crate) fn detail(self) -> String {
        match self {
            Self::Other(code) => format!("other (os error {code})"),
            other => other.as_str().to_string(),
        }
    }
}

/// OS error codes meaning "directory in use": Windows `ERROR_SHARING_VIOLATION`(32) /
/// `ERROR_LOCK_VIOLATION`(33), Unix `EBUSY`(16) / `ETXTBSY`(26). Misclassifying only adds an
/// `other` to the diagnostics; deletion behaviour is unchanged.
#[cfg(windows)]
const OS_BUSY: [i32; 2] = [32, 33];
#[cfg(not(windows))]
const OS_BUSY: [i32; 2] = [16, 26];

/// OS error code meaning "path too long".
#[cfg(windows)]
const OS_PATH_TOO_LONG: i32 = 206;
#[cfg(target_os = "macos")]
const OS_PATH_TOO_LONG: i32 = 63;
#[cfg(all(unix, not(target_os = "macos")))]
const OS_PATH_TOO_LONG: i32 = 36;

/// Translates an `io::Error` into an attributable outcome.
pub(crate) fn classify_io(error: &std::io::Error) -> Removal {
    // "Not found" counts as success: the target is gone, so the sweep goal is met.
    if error.kind() == std::io::ErrorKind::NotFound {
        return Removal::Reclaimed;
    }
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        return Removal::Denied;
    }
    if let Some(code) = error.raw_os_error() {
        if OS_BUSY.contains(&code) {
            return Removal::Busy;
        }
        if code == OS_PATH_TOO_LONG {
            return Removal::PathTooLong;
        }
        return Removal::Other(code);
    }
    Removal::Other(0)
}

/// Directories that could not be removed this round: **deduplicated by path**, each with a reason.
#[derive(Default)]
pub(crate) struct FailureTally {
    by_path: BTreeMap<PathBuf, Removal>,
}

impl FailureTally {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    /// How many directories were not removed (not "how many attempts").
    pub(crate) fn len(&self) -> usize {
        self.by_path.len()
    }

    pub(crate) fn clear(&mut self) {
        self.by_path.clear();
    }

    /// Records one failure; returns whether a log line with path and reason should be written
    /// for it. Deduplicated by path, one logged line per reason (see the design notes).
    pub(crate) fn record(&mut self, path: &Path, removal: Removal) -> Option<String> {
        debug_assert_ne!(
            removal,
            Removal::Reclaimed,
            "reclaimed 不该进失败表 —— 调用方先判掉它"
        );
        if self.by_path.contains_key(path) {
            return None;
        }
        let first_of_its_kind = !self.by_path.values().any(|seen| *seen == removal);
        self.by_path.insert(path.to_path_buf(), removal);
        first_of_its_kind.then(|| {
            format!(
                "[gui] webview sweep: cannot remove {}: {}",
                path.display(),
                removal.detail()
            )
        })
    }

    /// `busy=60, denied=1`: this round's unremoved directories summarised by reason.
    pub(crate) fn summary(&self) -> String {
        if self.by_path.is_empty() {
            return "no failures".to_string();
        }
        let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        for removal in self.by_path.values() {
            *counts.entry(removal.as_str()).or_default() += 1;
        }
        counts
            .into_iter()
            .map(|(reason, count)| format!("{reason}={count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Failures must carry a reason: busy / denied / path too long / other code / already gone.
    #[cfg(windows)]
    #[test]
    fn a_failed_removal_names_its_reason() {
        use std::io::{Error, ErrorKind};
        assert_eq!(classify_io(&Error::from_raw_os_error(32)), Removal::Busy);
        assert_eq!(classify_io(&Error::from_raw_os_error(33)), Removal::Busy);
        // Windows `ERROR_ACCESS_DENIED` maps to `PermissionDenied`, not "other".
        assert_eq!(classify_io(&Error::from_raw_os_error(5)), Removal::Denied);
        assert_eq!(
            classify_io(&Error::from_raw_os_error(206)),
            Removal::PathTooLong
        );
        assert_eq!(
            classify_io(&Error::from_raw_os_error(1_234)),
            Removal::Other(1_234)
        );
        // Target already gone: goal met, not a failure.
        assert_eq!(
            classify_io(&Error::from(ErrorKind::NotFound)),
            Removal::Reclaimed
        );
    }

    /// Off Windows, at least the cross-platform "denied" and "already gone" must be recognised.
    #[cfg(not(windows))]
    #[test]
    fn the_portable_reasons_are_recognized() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            classify_io(&Error::from(ErrorKind::PermissionDenied)),
            Removal::Denied
        );
        assert_eq!(
            classify_io(&Error::from(ErrorKind::NotFound)),
            Removal::Reclaimed
        );
    }

    /// **Invariant: a directory failing repeatedly counts once; one log line per reason.**
    #[test]
    fn a_repeated_failure_counts_the_directory_once() {
        let mut tally = FailureTally::new();
        let busy = Path::new("view-1");
        let denied = Path::new("view-2");

        assert_eq!(
            tally.record(busy, Removal::Busy).as_deref(),
            Some("[gui] webview sweep: cannot remove view-1: busy"),
            "第一种原因的第一个实例必须落一行带路径的日志"
        );
        // Second retry in the same round: neither counted again nor logged again.
        assert_eq!(tally.record(busy, Removal::Busy), None);
        // A second reason still logs a line: its remedy differs from "busy".
        assert_eq!(
            tally.record(denied, Removal::Denied).as_deref(),
            Some("[gui] webview sweep: cannot remove view-2: denied")
        );
        assert_eq!(tally.len(), 2, "两个目录，不是三次尝试");
        assert_eq!(tally.summary(), "busy=1, denied=1");

        tally.clear();
        assert!(tally.is_empty());
        assert_eq!(tally.summary(), "no failures");
    }

    /// Different raw error codes count separately: attribution must name the error.
    #[test]
    fn distinct_os_errors_stay_distinct() {
        let mut tally = FailureTally::new();
        assert!(tally.record(Path::new("a"), Removal::Other(1)).is_some());
        assert!(tally.record(Path::new("b"), Removal::Other(2)).is_some());
        assert_eq!(tally.len(), 2);
        // The summary merges them into one class ("other"); details are in their own log lines.
        assert_eq!(tally.summary(), "other=2");
    }
}
