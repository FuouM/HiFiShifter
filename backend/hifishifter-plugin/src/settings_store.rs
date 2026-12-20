//! Process-wide user settings and frontend preferences, shared with the standalone app's
//! configuration file.
//!
//! Design notes: docs/backend/hifishifter-plugin/settings_store.md

use hifishifter_kernel::config::UiSettings;
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Frontend preference keys keep the original `localStorage` `hifishifter.*` strings
/// (no name mapping).
pub const LOCALE_KEY: &str = "hifishifter.locale";

struct StoreState {
    /// Configuration directory; `None` means the system provided none, so settings live
    /// in memory only and are lost on restart.
    dir: Option<PathBuf>,
    settings: UiSettings,
    prefs: BTreeMap<String, String>,
}

impl StoreState {
    fn load() -> Self {
        let dir = resolve_dir();
        let settings = dir
            .as_deref()
            .map(hifishifter_kernel::config::load_ui_settings)
            .unwrap_or_default();
        let prefs = dir
            .as_deref()
            .map(hifishifter_kernel::config::load_frontend_prefs)
            .unwrap_or_default();
        apply_to_process(&settings);
        Self {
            dir,
            settings,
            prefs,
        }
    }

    /// A failed write is only logged: the session keeps running on the in-memory values.
    fn persist_settings(&self) {
        let Some(dir) = &self.dir else { return };
        hifishifter_kernel::config::save_ui_settings(dir, &self.settings);
    }

    fn persist_prefs(&self) {
        let Some(dir) = &self.dir else { return };
        hifishifter_kernel::config::save_frontend_prefs(dir, &self.prefs);
    }
}

/// Pushes one settings snapshot to the process-level consumers (ONNX session, stretch
/// defaults, import policy, render cache). Async session pre-warm is off under test
/// (see the design notes).
fn apply_to_process(settings: &UiSettings) {
    #[cfg(test)]
    hifishifter_kernel::vocoder_ort_session::set_async_session_prewarm(false);
    hifishifter_kernel::ui_settings_apply::apply(settings);
}

static STORE: Mutex<Option<StoreState>> = Mutex::new(None);

fn resolve_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        use std::sync::OnceLock;
        static TEST_DIR: OnceLock<PathBuf> = OnceLock::new();
        let dir = TEST_DIR.get_or_init(|| {
            let dir = std::env::temp_dir()
                .join(format!("hfs-plugin-settings-test-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            dir
        });
        Some(dir.clone())
    }
    #[cfg(not(test))]
    {
        hifishifter_kernel::config_location::resolve_and_create(None).ok()
    }
}

fn with_state<T>(f: impl FnOnce(&mut StoreState) -> T) -> T {
    let mut guard = STORE.lock_or_recover();
    if guard.is_none() {
        *guard = Some(StoreState::load());
    }
    f(guard.as_mut().expect("store initialized above"))
}

pub fn settings() -> UiSettings {
    with_state(|state| state.settings.clone())
}

// Settings revision, incremented on every write (cache stamp for hot paths).
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn revision() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::Acquire)
}

/// Applies a **partial** settings patch and persists it.
///
/// Merge semantics follow the standalone app's one-level deep merge
/// (`hifishifter_kernel::editor::settings::merge`), so unsent sibling fields keep their values.
pub fn save_settings_patch(patch: &serde_json::Value) -> Result<UiSettings, String> {
    let result = with_state(|state| {
        let base = serde_json::to_value(&state.settings).map_err(|e| e.to_string())?;
        let merged = hifishifter_kernel::editor::settings::merge(base, patch);
        let next: UiSettings =
            serde_json::from_value(merged).map_err(|e| format!("invalid ui settings: {e}"))?;
        state.settings = next;
        state.persist_settings();
        // Push to the process-level consumers (ONNX session, stretch defaults, import policy).
        apply_to_process(&state.settings);
        Ok(state.settings.clone())
    });
    if result.is_ok() {
        REVISION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    result
}

/// Cached "lock parameter lines" value, invalidated by [`revision`].
///
/// `true` (default): parameters follow the material (source-domain anchoring). `false`:
/// they stay at the project position when a clip moves.
pub fn lock_param_lines() -> bool {
    static CACHE: Mutex<Option<(u64, bool)>> = Mutex::new(None);
    let revision = revision();
    let mut guard = CACHE.lock_or_recover();
    if let Some((cached, value)) = *guard {
        if cached == revision {
            return value;
        }
    }
    let value = settings().lock_param_lines;
    // Log only when the value really changes (including the first read), so reports of
    // "I thought lock was on" can be traced without flooding the log.
    if guard.is_none_or(|(_, previous)| previous != value) {
        log::warn!(
            "[settings] lock_param_lines={value} revision={revision} (parameter lines now {})",
            if value {
                "follow the material"
            } else {
                "stay at their project position"
            }
        );
    }
    *guard = Some((revision, value));
    value
}

pub fn frontend_prefs() -> BTreeMap<String, String> {
    with_state(|state| state.prefs.clone())
}

pub fn save_frontend_prefs(patch: BTreeMap<String, String>) -> BTreeMap<String, String> {
    with_state(|state| {
        for (key, value) in patch {
            state.prefs.insert(key, value);
        }
        state.persist_prefs();
        state.prefs.clone()
    })
}

pub fn delete_frontend_prefs(keys: &[String]) -> BTreeMap<String, String> {
    with_state(|state| {
        for key in keys {
            state.prefs.remove(key);
        }
        state.persist_prefs();
        state.prefs.clone()
    })
}

/// Remembers the UI language under the frontend preference key [`LOCALE_KEY`], so both
/// sides stay in sync and the language follows the user to the standalone app.
pub fn set_locale(locale: &str) -> String {
    let mut patch = BTreeMap::new();
    patch.insert(LOCALE_KEY.to_string(), locale.to_string());
    save_frontend_prefs(patch);
    locale.to_string()
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Drops the in-memory state so the next access reloads from disk (a host restart).
    /// This is what proves settings really hit the disk and are not just in the mutex.
    pub(crate) fn simulate_restart() {
        let mut guard = STORE.lock_or_recover();
        *guard = None;
    }

    /// Temporary test configuration directory (the one `resolve_dir` returns under test).
    pub(crate) fn test_dir() -> PathBuf {
        resolve_dir().expect("test config dir")
    }

    /// Clears the test directory so each test starts clean.
    pub(crate) fn reset() {
        simulate_restart();
        let dir = test_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
    }

    /// Serializes this module's tests: `STORE` and `test_dir()` are process-wide singletons
    /// that `reset()` clears, so parallel tests would wipe each other's writes.
    pub(crate) fn exclusive() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock_or_recover()
    }
}

#[cfg(test)]
mod tests;
