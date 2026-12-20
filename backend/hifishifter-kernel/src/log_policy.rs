//! Single source of truth for log verbosity.
//!
//! Design notes: docs/backend/hifishifter-kernel/log_policy.md

use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

/// Built-in verbosity level (Low).
pub const DEFAULT_VERBOSITY: LogVerbosity = LogVerbosity::Low;
/// Policy file format version, for compatible upgrades (a future value falls back to the
/// built-in level without discarding the user's "no logs" choice).
pub const POLICY_VERSION: u32 = 1;
pub const VERBOSITY_ENV: &str = "HIFISHIFTER_LOG_VERBOSITY";
/// Legacy environment variable; values `off|error|warn|info|debug|trace`.
pub const LEGACY_LOG_ENV: &str = "HIFISHIFTER_LOG";

/// The four verbosity levels a user can choose.
///
/// serde's `rename_all` fixes the literals in `log_settings.json` and command payloads; the
/// frontend `LogVerbosity` union matches them verbatim, with no second mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogVerbosity {
    /// Produces nothing.
    Off,
    /// Failure signals (Error / Warn).
    #[default]
    Low,
    /// Low + session boundaries, user actions, key lifecycle.
    Medium,
    /// Medium + per-callback / per-block diagnostics, probes, environment details.
    High,
}

impl LogVerbosity {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|level| level.as_str() == value.trim().to_ascii_lowercase())
    }

    /// Level → `log` facade: the only mapping.
    pub fn level_filter(self) -> log::LevelFilter {
        match self {
            Self::Off => log::LevelFilter::Off,
            Self::Low => log::LevelFilter::Warn,
            Self::Medium => log::LevelFilter::Info,
            Self::High => log::LevelFilter::Debug,
        }
    }

    /// Level → full policy: the only mapping. Hosts and the frontend must not write
    /// `if verbosity == "high"` themselves.
    pub fn policy(self) -> LogPolicy {
        let (max_file_bytes, max_files, detail_cap_chars) = match self {
            Self::Off => (0, 0, 0),
            Self::Low => (8 * 1024 * 1024, 3, 1000),
            Self::Medium => (8 * 1024 * 1024, 3, 2000),
            // Keep more context while troubleshooting; the diagnostics bundle and the help-menu
            // status line show the policy readout.
            Self::High => (8 * 1024 * 1024, 5, 4000),
        };
        let enabled = self != Self::Off;
        LogPolicy {
            verbosity: self,
            level_filter: self.level_filter(),
            file_enabled: enabled,
            stderr_tee: enabled,
            host_sink: enabled,
            probes: self == Self::High,
            frontend_accept: FrontendAccept {
                error: enabled,
                warn: enabled && self != Self::Low,
                info: self == Self::Medium || self == Self::High,
                debug: self == Self::High,
            },
            detail_cap_chars,
            max_single_line_chars: if enabled { 4096 } else { 0 },
            max_file_bytes,
            max_files,
        }
    }
}

/// Which of the four frontend levels are accepted (Low forwards error only; see the policy matrix).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontendAccept {
    pub error: bool,
    pub warn: bool,
    pub info: bool,
    pub debug: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogPolicy {
    pub verbosity: LogVerbosity,
    pub level_filter: log::LevelFilter,
    pub file_enabled: bool,
    pub stderr_tee: bool,
    pub host_sink: bool,
    pub probes: bool,
    pub frontend_accept: FrontendAccept,
    pub detail_cap_chars: usize,
    pub max_single_line_chars: usize,
    pub max_file_bytes: u64,
    pub max_files: usize,
}

/// Where the effective level comes from. The UI disables the four options accordingly and
/// explains why (no new entry point).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicySource {
    Default,
    Persisted,
    /// The new `HIFISHIFTER_LOG_VERBOSITY` or `--log-verbosity`.
    Env,
    /// Legacy `HIFISHIFTER_LOG` compatibility mapping.
    EnvLegacy,
    /// Explicit override by the app's `--log-verbosity=<...>`.
    Cli,
}

impl PolicySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Persisted => "persisted",
            Self::Env => "env",
            Self::EnvLegacy => "env",
            Self::Cli => "cli",
        }
    }
    /// With a startup-argument / environment override the help menu's four options must be
    /// disabled (a change would not take effect).
    pub fn overrides_ui(self) -> bool {
        matches!(self, Self::Env | Self::EnvLegacy | Self::Cli)
    }
}

/// One level change (in-memory ring, exported to the diagnostics bundle's `policy_changes.jsonl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyChange {
    pub at: String,
    pub from: LogVerbosity,
    pub to: LogVerbosity,
    pub source: String,
}

/// Process-wide current level. `0..3` matches the indices of `LogVerbosity::ALL`.
static CURRENT: AtomicU8 = AtomicU8::new(LogVerbosity::Low as u8);
static SOURCE: Mutex<PolicySource> = Mutex::new(PolicySource::Default);
static OVERRIDE_HINT: OnceLock<String> = OnceLock::new();
static HOST_LOGGER_OWNED: AtomicBool = AtomicBool::new(false);
static LOGGING_HEALTHY: AtomicBool = AtomicBool::new(true);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());
static SESSION_ID: OnceLock<String> = OnceLock::new();
static CHANGES: Mutex<Vec<PolicyChange>> = Mutex::new(Vec::new());
const CHANGE_CAPACITY: usize = 64;

/// Legacy environment variable → four levels compatibility mapping (the only implementation).
pub fn legacy_env_verbosity(value: &str) -> Option<LogVerbosity> {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" => Some(LogVerbosity::Off),
        "error" | "warn" => Some(LogVerbosity::Low),
        "info" => Some(LogVerbosity::Medium),
        "debug" | "trace" => Some(LogVerbosity::High),
        _ => None,
    }
}

/// Parses an explicit override from `--log-verbosity=<x>` / `--log-verbosity x`.
pub fn cli_verbosity(args: &[String]) -> Option<LogVerbosity> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--log-verbosity=") {
            return LogVerbosity::parse(value);
        }
        if arg == "--log-verbosity" {
            return iter.next().and_then(|value| LogVerbosity::parse(value));
        }
    }
    None
}

/// Pure implementation of the priority chain, so tests can inject any combination (no
/// process-wide environment variables touched).
///
/// `① CLI/probe explicit override > ② legacy HIFISHIFTER_LOG > ③ persisted setting > ④ Low`.
pub fn resolve_initial(
    cli: Option<LogVerbosity>,
    new_env: Option<&str>,
    legacy_env: Option<&str>,
    persisted: Option<LogVerbosity>,
) -> (LogVerbosity, PolicySource) {
    if let Some(level) = cli {
        return (level, PolicySource::Cli);
    }
    if let Some(value) = new_env {
        if let Some(level) = LogVerbosity::parse(value) {
            return (level, PolicySource::Env);
        }
    }
    if let Some(value) = legacy_env {
        if let Some(level) = legacy_env_verbosity(value) {
            return (level, PolicySource::EnvLegacy);
        }
    }
    match persisted {
        Some(level) => (level, PolicySource::Persisted),
        None => (DEFAULT_VERBOSITY, PolicySource::Default),
    }
}

fn env_value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Startup policy load: read the persisted file → apply the priority chain → install
/// `log::set_max_level`.
///
/// Both hosts call it before the logger is installed; `load_initial` is idempotent (`INIT` runs
/// once), so the plugin and the CLAP shell calling in turn do not duplicate the change history.
pub fn load_initial(args: &[String]) -> LogPolicy {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let persisted = crate::log_settings::load_or_default().verbosity;
        let (level, source) = resolve_initial(
            cli_verbosity(args),
            env_value(VERBOSITY_ENV).as_deref(),
            env_value(LEGACY_LOG_ENV).as_deref(),
            Some(persisted),
        );
        *SOURCE.lock_or_recover() = source;
        if source.overrides_ui() {
            let _ = OVERRIDE_HINT.set(format!(
                "startup override active: {source:?} -> {level:?}; clear {} / {} / --log-verbosity to use the Help menu",
                VERBOSITY_ENV,
                LEGACY_LOG_ENV,
            ));
            if source == PolicySource::EnvLegacy {
                eprintln!("hifishifter: HIFISHIFTER_LOG overrides the UI log verbosity (use Help > Log verbosity after removing it)");
            }
        }
        CURRENT.store(level as u8, Ordering::SeqCst);
        // The session id is generated once; session header, footer and diagnostics read it.
        let id = crate::logfile::short_session_id();
        let _ = SESSION_ID.set(id);
        apply_to_log_facade(level);
        record_change(level, level, "startup");
    });
    current().policy()
}

/// Writes the current level into the `log` facade. The only entry allowed to call `set_max_level`.
fn apply_to_log_facade(level: LogVerbosity) {
    log::set_max_level(level.level_filter());
}

/// Runtime hot switch (called by the help menu). Under an override the UI disables the four
/// options; the backend still rejects explicitly so satellite windows or old frontends cannot
/// bypass it. Returns `false` when persisting failed.
pub fn apply(verbosity: LogVerbosity, source: PolicySource) -> bool {
    if SOURCE.lock_or_recover().overrides_ui() {
        return false;
    }
    if crate::log_settings::save(verbosity).is_err() {
        return false;
    }
    set_current(verbosity, source);
    true
}

/// Changes in-memory state only (tests, probes, future temporary elevation; no disk write).
pub fn set_current(verbosity: LogVerbosity, source: PolicySource) {
    let previous = current();
    CURRENT.store(verbosity as u8, Ordering::SeqCst);
    *SOURCE.lock_or_recover() = source;
    apply_to_log_facade(verbosity);
    // Write the self-proof line after the new level takes effect: Low still shows that the user
    // changed the level, otherwise nothing would explain the silence after switching to Off.
    if previous != verbosity {
        log::warn!(
            "[log] verbosity {}→{} source={} at={}",
            previous.as_str(),
            verbosity.as_str(),
            source.as_str(),
            crate::logfile::now_timestamp()
        );
        record_change(previous, verbosity, source.as_str());
    }
}

fn record_change(from: LogVerbosity, to: LogVerbosity, source: &str) {
    let mut changes = CHANGES.lock_or_recover();
    if changes.len() >= CHANGE_CAPACITY {
        changes.remove(0);
    }
    changes.push(PolicyChange {
        at: crate::logfile::now_timestamp(),
        from,
        to,
        source: source.to_owned(),
    });
}

pub fn current() -> LogVerbosity {
    LogVerbosity::ALL
        .into_iter()
        .find(|level| *level as u8 == CURRENT.load(Ordering::SeqCst))
        .unwrap_or(DEFAULT_VERBOSITY)
}

pub fn source() -> PolicySource {
    *SOURCE.lock_or_recover()
}

pub fn overridden() -> bool {
    source().overrides_ui()
}

pub fn override_hint() -> Option<&'static str> {
    OVERRIDE_HINT.get().map(String::as_str)
}

pub fn session_id() -> &'static str {
    SESSION_ID.get().map(String::as_str).unwrap_or("00000000")
}

pub fn policy() -> LogPolicy {
    current().policy()
}

pub fn file_enabled() -> bool {
    policy().file_enabled
}

pub fn probes_enabled() -> bool {
    policy().probes && log::max_level() >= log::LevelFilter::Debug
}

/// Content of the diagnostics bundle's `log_policy.json`: policy + source + session + health.
pub fn diagnostics_json() -> serde_json::Value {
    let policy = self::policy();
    serde_json::json!({
        "policyVersion": POLICY_VERSION,
        "verbosity": policy.verbosity.as_str(),
        "source": source().as_str(),
        "overridden": overridden(),
        "overrideHint": override_hint(),
        "sessionId": session_id(),
        "levelFilter": format!("{:?}", policy.level_filter),
        "fileEnabled": policy.file_enabled,
        "stderrTee": policy.stderr_tee,
        "hostSink": policy.host_sink,
        "probes": policy.probes,
        "frontendAccept": {
            "error": policy.frontend_accept.error,
            "warn": policy.frontend_accept.warn,
            "info": policy.frontend_accept.info,
            "debug": policy.frontend_accept.debug,
        },
        "detailCapChars": policy.detail_cap_chars,
        "maxSingleLineChars": policy.max_single_line_chars,
        "maxFileBytes": policy.max_file_bytes,
        "maxFiles": policy.max_files,
        "loggingHealthy": logging_healthy(),
        "hostLoggerOwned": host_logger_owned(),
        "lastError": last_error(),
    })
}

/// Content of the diagnostics bundle's `policy_changes.jsonl` (latest 64 ring entries).
pub fn diagnostics_changes_jsonl() -> String {
    change_log()
        .into_iter()
        .map(|change| {
            serde_json::json!({
                "at": change.at,
                "from": change.from.as_str(),
                "to": change.to.as_str(),
                "source": change.source,
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn change_log() -> Vec<PolicyChange> {
    CHANGES.lock_or_recover().clone()
}

// ── Log health (G5 / G14 / G15) ─────────────────────────────────────────────

/// The host took `log::set_logger` before the plugin: file logging is unavailable and must be
/// reported explicitly.
pub fn mark_host_logger_owned() {
    HOST_LOGGER_OWNED.store(true, Ordering::SeqCst);
    mark_unhealthy("host process already installed a global logger; file logging unavailable");
}

pub fn host_logger_owned() -> bool {
    HOST_LOGGER_OWNED.load(Ordering::SeqCst)
}

pub fn mark_unhealthy(reason: &str) {
    LOGGING_HEALTHY.store(false, Ordering::SeqCst);
    *LAST_ERROR.lock_or_recover() = crate::logfile::log_field(reason, 512);
}

pub fn logging_healthy() -> bool {
    LOGGING_HEALTHY.load(Ordering::SeqCst)
}

pub fn last_error() -> Option<String> {
    let error = LAST_ERROR.lock_or_recover().clone();
    (!error.is_empty()).then_some(error)
}

/// Tests only: resets process-wide policy state (dependent crates' tests must be able to call it).
pub fn reset_for_tests() {
    CURRENT.store(DEFAULT_VERBOSITY as u8, Ordering::SeqCst);
    *SOURCE.lock_or_recover() = PolicySource::Default;
    HOST_LOGGER_OWNED.store(false, Ordering::SeqCst);
    LOGGING_HEALTHY.store(true, Ordering::SeqCst);
    LAST_ERROR.lock_or_recover().clear();
    CHANGES.lock_or_recover().clear();
}

#[cfg(test)]
mod tests;
