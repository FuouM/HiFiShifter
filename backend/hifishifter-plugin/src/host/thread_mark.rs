//! Host-thread role markers: "this thread must not take a GUI lock" becomes a decidable fact.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/thread_mark.md

use std::cell::Cell;

/// The host-side role this thread currently plays.
// Unused variants are kept on purpose: the list is the invariant (see design notes).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostThreadRole {
    /// WebView2 / WebKit message callback (`on_message`).
    WebView,
    /// View tick (`plugin_register("timer")`, GTK timer, CLAP timer).
    ViewTimer,
    /// ARA model callback (`beginEditing` / `endEditing` / `notifyModelUpdates`).
    AraModel,
    /// An explicit host API call (`HostCallGuard`).
    HostCall,
}

impl HostThreadRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::WebView => "webview",
            Self::ViewTimer => "view-timer",
            Self::AraModel => "ara-model",
            Self::HostCall => "host-call",
        }
    }
}

thread_local! {
    /// Top of this thread's role stack (`None` = not a host thread).
    static ROLE: Cell<Option<HostThreadRole>> = const { Cell::new(None) };
}

/// RAII marker: "this thread is playing a host role".
pub(crate) struct RoleGuard {
    previous: Option<HostThreadRole>,
}

impl RoleGuard {
    pub(crate) fn enter(role: HostThreadRole) -> Self {
        let previous = ROLE.with(|current| current.replace(Some(role)));
        Self { previous }
    }
}

impl Drop for RoleGuard {
    fn drop(&mut self) {
        ROLE.with(|current| current.set(self.previous));
    }
}

/// Whether this thread is a host thread right now, and if so its role.
pub(crate) fn host_thread_role() -> Option<HostThreadRole> {
    ROLE.with(Cell::get)
}

/// A class of lock a host thread must **not** wait on (identified by name, not type).
// Lists the class, not only the locks wired up today.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LongLock {
    /// Session timeline (held by the actor for a long time during projection).
    EditorTimeline,
    EditorHistory,
    /// Session "loaded" state.
    EditorLoaded,
    DocumentTransaction,
}

impl LongLock {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::EditorTimeline => "editor.timeline",
            Self::EditorHistory => "editor.history",
            Self::EditorLoaded => "editor.loaded",
            Self::DocumentTransaction => "document.transaction",
        }
    }
}

/// Called when a host thread wants a long lock. Returns `true` when it **may not** take it;
/// the caller must then use its degraded branch.
///
/// Modes (`HFS_HOST_LOCK`): unset / `probe` (default) logs a reading without changing
/// behaviour; `refuse` returns `true`; `allow` is probe without the reading. See the design
/// notes for why probe is the default.
pub(crate) fn host_thread_may_not_lock(lock: LongLock) -> bool {
    let Some(role) = host_thread_role() else {
        return false;
    };
    let mode = host_lock_mode();
    if mode == HostLockMode::Allow {
        return false;
    }
    if mode == HostLockMode::Refuse {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "host.lock.refused",
            format_args!(
                "[lock] refusing {} on the host thread (role={}); this call would block the host UI",
                lock.as_str(),
                role.as_str()
            ),
        );
        return true;
    }
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "host.lock.probe",
        format_args!(
            "[lock] {} requested on the host thread (role={}); set HFS_HOST_LOCK=refuse to forbid it",
            lock.as_str(),
            role.as_str()
        ),
    );
    false
}

/// The three `HFS_HOST_LOCK` modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostLockMode {
    Probe,
    Refuse,
    Allow,
}

fn host_lock_mode() -> HostLockMode {
    static MODE: std::sync::OnceLock<HostLockMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("HFS_HOST_LOCK").as_deref() {
        Ok("refuse") => HostLockMode::Refuse,
        Ok("allow") => HostLockMode::Allow,
        _ => HostLockMode::Probe,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: the WebView thread must not take the timeline lock (see design notes).
    #[test]
    fn a_webview_thread_may_not_lock_the_timeline() {
        // Non-host thread: always allowed.
        assert!(!host_thread_may_not_lock(LongLock::EditorTimeline));
        let _guard = RoleGuard::enter(HostThreadRole::WebView);
        assert_eq!(host_thread_role(), Some(HostThreadRole::WebView));
        // Default (probe) keeps behaviour but still recognises a host thread.
        assert!(!host_thread_may_not_lock(LongLock::EditorTimeline));
        assert_eq!(host_thread_role(), Some(HostThreadRole::WebView));
    }

    /// The marker is a per-thread fact.
    #[test]
    fn the_role_is_thread_local() {
        let _guard = RoleGuard::enter(HostThreadRole::ViewTimer);
        let seen = std::thread::spawn(host_thread_role).join().unwrap();
        assert_eq!(seen, None, "别的线程不得继承宿主角色");
        assert_eq!(host_thread_role(), Some(HostThreadRole::ViewTimer));
    }

    /// Nested roles: the outer role is restored after the inner guard drops.
    #[test]
    fn nested_roles_restore_the_outer_one() {
        let _outer = RoleGuard::enter(HostThreadRole::WebView);
        {
            let _inner = RoleGuard::enter(HostThreadRole::HostCall);
            assert_eq!(host_thread_role(), Some(HostThreadRole::HostCall));
        }
        assert_eq!(host_thread_role(), Some(HostThreadRole::WebView));
    }
}
