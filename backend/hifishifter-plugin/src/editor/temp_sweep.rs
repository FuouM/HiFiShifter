//! Sharded sweep of temporary sub-directories in the local data directory.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/temp_sweep.md

use hifishifter_plugin_core::sync::MutexExt;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use super::sweep_reason::{classify_io, FailureTally, Removal};

/// Age after which a directory is deleted when its name has no recognisable owner PID.
const STALE_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Marker for a directory already decided for deletion but possibly not yet fully removed.
/// A suffix, so the owner PID in the name survives; see the design notes.
const DELETING_MARK: &str = ".deleting-";

/// How often the root directories are rescanned (60 s, not every tick; see the design notes).
const RESCAN_EVERY: Duration = Duration::from_secs(60);

/// Clock tolerance when judging PID reuse. Directory and process creation times come from
/// two different system calls (and NTFS timestamps update lazily); 2 s absorbs that and is far
/// below the gap needed for two processes to reuse one PID.
const PID_REUSE_SLACK: Duration = Duration::from_secs(2);

/// Readings of one scan, including why directories were kept (see the design notes).
#[derive(Default, Clone, Copy)]
struct ScanStats {
    /// Total sub-directories seen under the roots (alive or not).
    dirs: usize,
    /// Directories judged stale and queued.
    stale: usize,
    /// Directories whose owner has exited.
    gone: usize,
    /// Directories whose owner is still alive.
    alive: usize,
    /// Probe failed (e.g. access denied): directories **conservatively kept**.
    denied: usize,
}

/// One sweep queue per process.
struct SweepState {
    /// Directories to delete this round. Empty = not scanned yet, or finished.
    pending: VecDeque<PathBuf>,
    /// Whether a scan has run at least once (the first scan ignores [`RESCAN_EVERY`]).
    scanned: bool,
    /// Time of the last scan.
    last_scan: Instant,
    /// Last scan readings (to log only on **change**).
    stats: ScanStats,
    /// Directories reclaimed this round (logged when the queue drains, then reset).
    reclaimed: u64,
    /// Directories that could not be removed this round, **deduplicated by path** with a
    /// reason. Rules live in [`crate::editor::sweep_reason`]; this module is compiled under
    /// `#[cfg(not(test))]`.
    failures: FailureTally,
    /// Whether the one-off disk-usage report has been dispatched.
    size_report_spawned: bool,
}

static SWEEP: OnceLock<Mutex<SweepState>> = OnceLock::new();

fn state() -> &'static Mutex<SweepState> {
    SWEEP.get_or_init(|| {
        Mutex::new(SweepState {
            pending: VecDeque::new(),
            scanned: false,
            last_scan: Instant::now(),
            stats: ScanStats::default(),
            reclaimed: 0,
            failures: FailureTally::new(),
            size_report_spawned: false,
        })
    })
}

/// Handles one directory to delete; returns whether work was done. Called from the
/// `recv_timeout` timeout branch of `EditorSession::run`, so it only runs when the command
/// queue is idle; one directory per call spreads the deletion over many 100 ms ticks.
pub(crate) fn sweep_step() -> bool {
    let path = {
        let mut state = state().lock_or_recover();
        let now = Instant::now();
        let due = !state.scanned
            || (state.pending.is_empty() && now.duration_since(state.last_scan) >= RESCAN_EVERY);
        if due {
            let (pending, stats) = collect_stale_dirs();
            // Log only on change (steady state would flood the diagnostics file); the first
            // scan must log, as it is the only reading of how much has accumulated.
            let changed = !state.scanned || stats.dirs != state.stats.dirs || stats.stale > 0;
            state.pending = pending;
            state.stats = stats;
            state.scanned = true;
            state.last_scan = now;
            if changed {
                crate::gui_log_line(&format!(
                    "webview profiles: dirs={} gone={} alive={} denied={} stale={} reclaimed={} failed={}",
                    stats.dirs,
                    stats.gone,
                    stats.alive,
                    stats.denied,
                    stats.stale,
                    state.reclaimed,
                    state.failures.len()
                ));
            }
            // Separate thread: walking 7 GiB takes seconds. This is diagnostics only and must
            // never run on the session actor.
            if !state.size_report_spawned && stats.dirs > 0 {
                state.size_report_spawned = true;
                spawn_size_report();
            }
        }
        match state.pending.pop_front() {
            Some(path) => path,
            None => return false,
        }
    };
    let removal = remove_stale_dir(&path);
    let mut state = state().lock_or_recover();
    if removal == Removal::Reclaimed {
        state.reclaimed += 1;
    } else if let Some(line) = state.failures.record(&path, removal) {
        crate::gui_log_line(&line);
    }
    if state.pending.is_empty() && (state.reclaimed > 0 || !state.failures.is_empty()) {
        // Queue drained: log this round's result, then wait for the next rescan.
        crate::gui_log_line(&format!(
            "webview profiles swept: reclaimed={} failed={} ({}) (the rest is kept for the next scan)",
            state.reclaimed,
            state.failures.len(),
            state.failures.summary()
        ));
        state.reclaimed = 0;
        state.failures.clear();
    }
    true
}

/// Scans the two root directories; returns (delete queue, readings).
fn collect_stale_dirs() -> (VecDeque<PathBuf>, ScanStats) {
    let mut pending = VecDeque::new();
    let mut stats = ScanStats::default();
    for (subdir, prefix) in super::TEMP_SWEEP_TARGETS {
        collect_stale_in(
            &hifishifter_kernel::config_location::local_data_subdir(subdir),
            prefix,
            &mut pending,
            &mut stats,
        );
    }
    // Two more **unbounded** caches (`capture\`, `transfer\`) with no other reclaim point.
    // Only the criterion differs (age instead of owner), so they reuse the same queue and tick.
    collect_aged_files(
        &hifishifter_kernel::config_location::local_data_subdir("capture"),
        &[(".hfscap", STALE_AGE), (".part", Duration::from_secs(3600))],
        &mut pending,
    );
    collect_aged_files(
        &hifishifter_kernel::config_location::local_data_subdir("transfer"),
        &[("", STALE_AGE)],
        &mut pending,
    );
    (pending, stats)
}

/// Queues files older than the given age. By age, not "keep only the newest per take": the
/// take GUID contains `-`, so prefix grouping could merge two recordings and delete a live one.
fn collect_aged_files(root: &Path, rules: &[(&str, Duration)], pending: &mut VecDeque<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let age = rules
            .iter()
            .find(|(suffix, _)| suffix.is_empty() || name.ends_with(suffix))
            .map(|(_, age)| *age);
        let Some(age) = age else { continue };
        if is_older_than(&path, now, age) {
            pending.push_back(path);
        }
    }
}

fn collect_stale_in(
    root: &Path,
    prefix: &str,
    pending: &mut VecDeque<PathBuf>,
    stats: &mut ScanStats,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    let own = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        stats.dirs += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_marked_for_deletion(&name) {
            pending.push_back(path);
            stats.stale += 1;
            continue;
        }
        let removable = match pid_after_prefix(&name, prefix) {
            // Keep our own directory (it may be in use by this session).
            Some(pid) if pid == own => false,
            Some(pid) => match owner_verdict(pid, &path) {
                OwnerVerdict::Gone => {
                    stats.gone += 1;
                    true
                }
                OwnerVerdict::Alive => {
                    stats.alive += 1;
                    false
                }
                OwnerVerdict::Unknown => {
                    stats.denied += 1;
                    false
                }
            },
            None => is_older_than(&path, now, STALE_AGE),
        };
        if removable {
            pending.push_back(path);
            stats.stale += 1;
        }
    }
}

/// Verdict on the owner process.
enum OwnerVerdict {
    /// Owner exited (including a pinned zombie process object and PID reuse by a newer process).
    Gone,
    /// Owner still alive.
    Alive,
    /// Cannot tell (e.g. access denied). **Conservatively kept.**
    Unknown,
}

fn owner_verdict(pid: u32, dir: &Path) -> OwnerVerdict {
    match process_probe(pid) {
        // Process does not exist, **or** it has exited.
        ProcessProbe::Gone => OwnerVerdict::Gone,
        // Cannot tell (e.g. access denied): must **not** be treated as exited.
        ProcessProbe::Unknown => OwnerVerdict::Unknown,
        ProcessProbe::Alive(start) => {
            // The directory is created when the owner starts. A process with this PID that is
            // **newer** than the directory cannot be the owner: exact PID-reuse criterion.
            match dir.metadata().ok().and_then(|meta| meta.created().ok()) {
                Some(created) if start > created + PID_REUSE_SLACK => OwnerVerdict::Gone,
                // No creation time: fall back to "alive means keep"; prefer under-deleting.
                _ => OwnerVerdict::Alive,
            }
        }
    }
}

/// Result of the liveness probe. Three states: "cannot tell" must stay apart from "does not
/// exist" (deleting on the former is irreversible, not deleting on the latter only costs disk).
enum ProcessProbe {
    // 只有 Windows 的 `process_probe` 会构造这两档；非 Windows 恒为 Unknown。
    #[cfg_attr(not(windows), allow(dead_code))]
    Gone,
    #[cfg_attr(not(windows), allow(dead_code))]
    Alive(SystemTime),
    Unknown,
}

/// Rename first, then delete: renaming takes milliseconds, deleting can be slow.
fn remove_stale_dir(path: &Path) -> Removal {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_marked_for_deletion(&name) {
        // Renamed in an earlier round: delete directly.
        return match std::fs::remove_dir_all(path) {
            Ok(()) => Removal::Reclaimed,
            Err(error) => classify_io(&error),
        };
    }
    let Some(parent) = path.parent() else {
        return Removal::Other(0);
    };
    let marked = parent.join(format!("{name}{DELETING_MARK}{}", std::process::id()));
    // Clear an existing target first (left by a failed earlier deletion).
    if marked.exists() {
        let _ = std::fs::remove_dir_all(&marked);
    }
    if let Err(error) = std::fs::rename(path, &marked) {
        // No in-place fallback: a failed rename means busy or denied; deleting in place could
        // **partially delete** a live profile. Leave it for the next scan.
        return classify_io(&error);
    }
    match std::fs::remove_dir_all(&marked) {
        Ok(()) => Removal::Reclaimed,
        Err(error) => classify_io(&error),
    }
}

fn is_marked_for_deletion(name: &str) -> bool {
    name.contains(DELETING_MARK)
}

/// `{prefix}{pid}-...` -> pid.
fn pid_after_prefix(name: &str, prefix: &str) -> Option<u32> {
    name.strip_prefix(prefix)?.split('-').next()?.parse().ok()
}

fn is_older_than(path: &Path, now: SystemTime, age: Duration) -> bool {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|elapsed| elapsed > age)
}

/// One-off report of the `webview` root's disk usage (diagnostic only).
fn spawn_size_report() {
    let root = hifishifter_kernel::config_location::local_data_subdir("webview");
    let spawned = std::thread::Builder::new()
        .name("hfs-profile-size".into())
        .spawn(move || {
            let (dirs, bytes) = dir_usage(&root);
            crate::gui_log_line(&format!(
                "webview profiles on disk: dirs={dirs} bytes={bytes} mib={}",
                bytes / (1024 * 1024)
            ));
        });
    if let Err(error) = spawned {
        // If the thread cannot start we only lose one reading.
        crate::gui_log_line(&format!("profile size report skipped: {error}"));
    }
}

/// Recursively counts directories and bytes (read-only, tolerates any error).
fn dir_usage(root: &Path) -> (usize, u64) {
    let mut dirs = 0;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    dirs += 1;
                    stack.push(entry.path());
                }
                Ok(kind) if kind.is_file() => {
                    if let Ok(meta) = entry.metadata() {
                        bytes = bytes.saturating_add(meta.len());
                    }
                }
                _ => {}
            }
        }
    }
    (dirs, bytes)
}

/// Liveness probe of the owner process. The criterion is the **exit code**
/// (`STILL_ACTIVE`), not whether the process can be opened; see the design notes.
#[cfg(windows)]
fn process_probe(pid: u32) -> ProcessProbe {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    /// The only `GetExitCodeProcess` value meaning "still running" (`STILL_ACTIVE`).
    const STILL_ACTIVE_CODE: u32 = 259;
    // ERROR_INVALID_PARAMETER: PID does not exist. Any other error means "cannot tell".
    const ERROR_INVALID_PARAMETER: i32 = 87;
    // SAFETY: only queries a kernel object; the returned handle is closed immediately.
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => handle,
        Err(error) => {
            let code = error.code().0 & 0xFFFF;
            return if code == ERROR_INVALID_PARAMETER {
                ProcessProbe::Gone
            } else {
                ProcessProbe::Unknown
            };
        }
    };
    // Core: the exit code is the only criterion for whether this PID's process still runs.
    let mut exit_code = 0u32;
    let probed = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    if probed.is_err() {
        let _ = unsafe { CloseHandle(handle) };
        return ProcessProbe::Unknown;
    }
    if exit_code != STILL_ACTIVE_CODE {
        let _ = unsafe { CloseHandle(handle) };
        return ProcessProbe::Gone;
    }
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: all four output pointers point to valid FILETIMEs on this stack.
    let queried =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    let _ = unsafe { CloseHandle(handle) };
    if queried.is_err() {
        return ProcessProbe::Unknown;
    }
    match filetime_to_system_time(created) {
        Some(start) => ProcessProbe::Alive(start),
        None => ProcessProbe::Unknown,
    }
}

/// `FILETIME` (100 ns since 1601-01-01) -> `SystemTime`.
#[cfg(windows)]
fn filetime_to_system_time(time: windows::Win32::Foundation::FILETIME) -> Option<SystemTime> {
    // Seconds from 1601-01-01 to 1970-01-01.
    const EPOCH_DIFFERENCE_SECS: u64 = 11_644_473_600;
    let ticks = ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
    let secs = ticks / 10_000_000;
    let nanos = ((ticks % 10_000_000) * 100) as u32;
    let since_unix = secs.checked_sub(EPOCH_DIFFERENCE_SECS)?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(since_unix, nanos))
}

/// No WebView2 shape off Windows; keep the safe default "owner is alive" and delete nothing.
#[cfg(not(windows))]
fn process_probe(_pid: u32) -> ProcessProbe {
    ProcessProbe::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_prefix_parsing_matches_the_directory_naming() {
        assert_eq!(pid_after_prefix("view-1234", "view-"), Some(1234));
        assert_eq!(pid_after_prefix("hfs-ui-4321-2-", "hfs-ui-"), Some(4321));
        // Name does not match the format => no owner; the age fallback decides.
        assert_eq!(pid_after_prefix("webview", "view-"), None);
        assert_eq!(pid_after_prefix("view-notanumber-1", "view-"), None);
        assert_eq!(pid_after_prefix("hfs-ui--1-", "hfs-ui-"), None);
    }

    /// Directories carrying the deletion marker must be reclaimed first, regardless of age.
    #[test]
    fn a_marked_directory_is_collected_regardless_of_age() {
        let root = scratch("mark");
        let marked = root.join(format!("view-1-1{DELETING_MARK}{}", std::process::id()));
        std::fs::create_dir_all(&marked).unwrap();
        let mut pending = VecDeque::new();
        let mut stats = ScanStats::default();
        collect_stale_in(&root, "view-", &mut pending, &mut stats);
        assert!(
            pending.iter().any(|path| path == &marked),
            "带删除标记的目录必须进入待删队列"
        );
        assert_eq!(stats.dirs, 1);
        assert_eq!(stats.stale, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Our own directory stays; directories with a vanished owner are queued; non-directories
    /// are skipped.
    #[test]
    fn only_directories_whose_owner_is_gone_are_collected() {
        let root = scratch("collect");
        let own = root.join(format!("view-{}", std::process::id()));
        // A PID that practically cannot exist (far above the Windows process-table limit).
        let gone = root.join("view-4294967290");
        let plain_file = root.join("view-4294967291");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::write(&plain_file, b"x").unwrap();

        let mut pending = VecDeque::new();
        let mut stats = ScanStats::default();
        collect_stale_in(&root, "view-", &mut pending, &mut stats);

        assert!(own.exists(), "本次进程自己的目录必须保留");
        assert!(
            pending.iter().any(|path| path == &gone),
            "属主已退出的目录必须进队"
        );
        assert!(
            !pending.iter().any(|path| path == &own),
            "自己的目录不得进队"
        );
        assert!(plain_file.exists(), "非目录条目不得被删");
        assert_eq!(stats.dirs, 2, "只统计目录");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// After a successful `remove_stale_dir` the original path must be gone, with no marker left.
    #[test]
    fn removal_renames_then_deletes() {
        let root = scratch("remove");
        let target = root.join("view-4294967290");
        std::fs::create_dir_all(target.join("Cache")).unwrap();
        std::fs::write(target.join("Cache").join("blob"), b"data").unwrap();
        assert_eq!(
            remove_stale_dir(&target),
            Removal::Reclaimed,
            "改名 + 删除必须成功"
        );
        assert!(!target.exists(), "原目录必须消失");
        let leftovers = std::fs::read_dir(&root).unwrap().flatten().count();
        assert_eq!(leftovers, 0, "不得留下删除标记目录");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hfs-sweep-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }
}
