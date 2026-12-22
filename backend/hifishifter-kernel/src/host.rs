//! Exit through which kernel workers call back into the host.
//!
//! Design notes: docs/backend/hifishifter-kernel/host.md

use std::sync::{Arc, OnceLock};

use crate::engine_command::EngineCommand;

/// Callbacks the host must provide. The methods follow call-site semantics rather than host
/// internals; e.g. `take_pitch_pending_flag` is one atomic read-and-clear, since get + clear
/// would let two consumers both see `true`.
pub trait HostCallbacks: Send + Sync + 'static {
    /// Delivers an engine command to the device layer.
    ///
    /// The plugin side may drop it or turn it into an ARA renderer request; up to the implementer.
    fn send_engine_command(&self, command: EngineCommand);

    /// Whether the host's "automatic background pre-render" switch is on.
    fn auto_background_render_enabled(&self) -> bool;

    /// Consumes the "pitch-related work pending" flag: returns the previous value and clears it.
    ///
    /// Must be atomic: the call site means "if it was set, trigger one render"; split read +
    /// clear would make concurrent consumers trigger twice.
    fn take_pitch_pending_flag(&self) -> bool;

    /// Asks the host to start/continue background rendering.
    ///
    /// Implementations must tolerate a missing host: do nothing, never panic.
    fn request_background_render(&self);
}

/// Host callbacks that can be held across threads.
pub type SharedHostCallbacks = Arc<dyn HostCallbacks>;

/// Kernel-side host exit. The host calls `install` once at assembly; before that every call
/// silently degrades.
pub struct HostServices {
    inner: OnceLock<SharedHostCallbacks>,
}

impl HostServices {
    /// Builds an empty exit (`const` so it can live in a `static`).
    pub const fn new() -> Self {
        Self {
            inner: OnceLock::new(),
        }
    }

    /// Installs the host implementation. Returns `false` if already installed (no replacement).
    pub fn install(&self, callbacks: SharedHostCallbacks) -> bool {
        self.inner.set(callbacks).is_ok()
    }

    pub fn is_installed(&self) -> bool {
        self.inner.get().is_some()
    }

    pub fn send_engine_command(&self, command: EngineCommand) {
        if let Some(host) = self.inner.get() {
            host.send_engine_command(command);
        }
    }

    /// Whether automatic background pre-render is on; without a host it counts as off.
    pub fn auto_background_render_enabled(&self) -> bool {
        self.inner
            .get()
            .is_some_and(|host| host.auto_background_render_enabled())
    }

    pub fn take_pitch_pending_flag(&self) -> bool {
        self.inner
            .get()
            .is_some_and(|host| host.take_pitch_pending_flag())
    }

    pub fn request_background_render(&self) {
        if let Some(host) = self.inner.get() {
            host.request_background_render();
        }
    }
}

impl Default for HostServices {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide host exit (a process-level singleton; see the docs page for why).
pub fn host() -> &'static HostServices {
    static HOST: HostServices = HostServices::new();
    &HOST
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Recording fake host: stores the kernel's calls verbatim for assertions.
    #[derive(Default)]
    struct RecordingHost {
        auto_enabled: AtomicBool,
        pitch_pending: AtomicBool,
        renders_requested: AtomicUsize,
        commands_received: AtomicUsize,
    }

    impl HostCallbacks for RecordingHost {
        fn send_engine_command(&self, _command: EngineCommand) {
            self.commands_received.fetch_add(1, Ordering::Relaxed);
        }
        fn auto_background_render_enabled(&self) -> bool {
            self.auto_enabled.load(Ordering::Relaxed)
        }
        fn take_pitch_pending_flag(&self) -> bool {
            self.pitch_pending.swap(false, Ordering::AcqRel)
        }
        fn request_background_render(&self) {
            self.renders_requested.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Without a host it must degrade silently, not panic: the kernel is used directly by unit
    /// tests and the plugin, where no host exists.
    #[test]
    fn an_uninstalled_outlet_is_a_silent_no_op() {
        let host = HostServices::new();
        assert!(!host.is_installed());
        assert!(!host.auto_background_render_enabled());
        assert!(!host.take_pitch_pending_flag());
        host.request_background_render();
        host.send_engine_command(EngineCommand::Stop);
    }

    /// With a host installed, calls are forwarded verbatim.
    #[test]
    fn an_installed_outlet_forwards_every_call() {
        let host = HostServices::new();
        let recorder = Arc::new(RecordingHost::default());
        recorder.auto_enabled.store(true, Ordering::Relaxed);
        recorder.pitch_pending.store(true, Ordering::Relaxed);
        assert!(host.install(recorder.clone()));

        assert!(host.auto_background_render_enabled());
        assert!(host.take_pitch_pending_flag());
        host.request_background_render();
        host.send_engine_command(EngineCommand::Stop);

        assert_eq!(recorder.renders_requested.load(Ordering::Relaxed), 1);
        assert_eq!(recorder.commands_received.load(Ordering::Relaxed), 1);
    }

    /// Consuming the flag must succeed only once: the second read must be `false`. Otherwise
    /// two consumers would each trigger a render (a render started twice when opening a project).
    #[test]
    fn taking_the_pitch_pending_flag_consumes_it() {
        let host = HostServices::new();
        let recorder = Arc::new(RecordingHost::default());
        recorder.pitch_pending.store(true, Ordering::Relaxed);
        assert!(host.install(recorder.clone()));

        assert!(host.take_pitch_pending_flag(), "第一次应当拿到 true");
        assert!(!host.take_pitch_pending_flag(), "第二次必须已经是 false");
    }

    /// A second install must fail and not replace the existing host.
    #[test]
    fn installing_twice_keeps_the_first_host() {
        let host = HostServices::new();
        let first = Arc::new(RecordingHost::default());
        let second = Arc::new(RecordingHost::default());

        assert!(host.install(first.clone()));
        assert!(!host.install(second.clone()));

        first.auto_enabled.store(true, Ordering::Relaxed);
        assert!(host.auto_background_render_enabled());
        assert!(!second.auto_enabled.load(Ordering::Relaxed));
    }
}
