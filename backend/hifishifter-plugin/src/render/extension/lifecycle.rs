//! Component lifecycle: the single entry sequence shared by VST3 and CLAP.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/lifecycle.md

use super::*;

/// Maximum wait for the first block of an offline pass (ms); see
/// [`ExtensionOwner::await_offline_first_block`]. 5 s, not the 15 s whole-round budget
/// (`OFFLINE_PREPARE_TIMEOUT`): normal exports converge in 0.2-1.5 s.
const OFFLINE_FIRST_BLOCK_BUDGET: std::time::Duration = std::time::Duration::from_millis(5_000);

impl ExtensionOwner {
    /// Host declares the project sample rate (and optionally offline intent): the single setup
    /// sequence for both formats. Failure returns `Err` (the shell logs it; VST3 still returns
    /// kResultOk, CLAP true): an offline-prepare timeout must not get the plug-in kicked out.
    pub fn setup_processing(
        self: &Arc<Self>,
        sample_rate: f64,
        offline_declared: bool,
    ) -> Result<(), String> {
        self.set_setup_sample_rate(sample_rate);
        // The process mode is settled here too: `setup_process_mode` has three readers
        // (`capture_prepare_job`, `note_preview_block`, `processing_started`), and CLAP used to
        // never write it, so CLAP offline exports lacked the user curve. CLAP has no kPrefetch:
        // realtime records 0, offline 2, same values as the VST3 enum.
        self.set_setup_process_mode(if offline_declared { 2 } else { 0 });
        self.arm_capture_rendering();
        if !offline_declared {
            return Ok(());
        }
        self.prepare_offline_now("setup_processing")
    }

    /// Single entry for offline preparation on a host callback: tries once, never waits for
    /// synthesis (these callbacks run on the host UI thread). If not ready it starts a
    /// dedicated finishing thread (`spawn_offline_prepare_worker`) and returns `Err`.
    /// Readout: `[capture] offline prepare: ready=... waited_ms=... reason=...`.
    fn prepare_offline_now(self: &Arc<Self>, at: &'static str) -> Result<(), String> {
        let started = std::time::Instant::now();
        let readiness = self.try_prepare_offline_once()?;
        let waited_ms = started.elapsed().as_millis();
        if readiness.is_ready() {
            log::info!("[capture] offline prepare: ready=true waited_ms={waited_ms} at {at}");
            return Ok(());
        }
        let reason = readiness.reason();
        crate::log_line(&format!(
            "[capture] offline prepare: ready=false waited_ms={waited_ms} reason={reason} at {at}"
        ));
        self.spawn_offline_prepare_worker();
        Err(format!(
            "offline preparation is still running ({reason}) after {waited_ms} ms; a background \
             worker is finishing it"
        ))
    }

    /// Starts a background thread that finishes offline preparation (one at a time). The host
    /// never retries `setupProcessing`, so without it the export would be silent.
    fn spawn_offline_prepare_worker(self: &Arc<Self>) {
        if self
            .offline_prepare_worker
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let owner = Arc::clone(self);
        let started = std::time::Instant::now();
        let spawned = std::thread::Builder::new()
            .name("hifishifter-offline-prepare".into())
            .spawn(move || {
                let result = owner.prepare_offline_blocking(started + OFFLINE_PREPARE_TIMEOUT);
                owner.offline_prepare_worker.store(false, Ordering::Release);
                let waited_ms = started.elapsed().as_millis();
                match result {
                    Ok(()) => {
                        log::info!("[capture] offline prepare: ready=true waited_ms={waited_ms}")
                    }
                    Err(error) => log::warn!(
                        "[capture] offline prepare: ready=false waited_ms={waited_ms} error={error}"
                    ),
                }
            });
        if spawned.is_err() {
            self.offline_prepare_worker.store(false, Ordering::Release);
        }
    }

    /// First block of an offline pass: waits for the snapshot so silence is not baked into the
    /// output. Allowed only on the offline render thread (not realtime, no host message pump),
    /// waits once, then later blocks report `RenderOutcome::NotReady`. See the design notes.
    pub(crate) fn await_offline_first_block(&self) {
        if self.offline_first_block_waited.swap(true, Ordering::AcqRel) {
            return;
        }
        if !self.renders_playback() || self.snapshots.iter().all(|snapshot| snapshot.is_ready()) {
            return;
        }
        // Extra guard: some hosts drive offline pre-roll synchronously on the UI thread, where
        // sleeping the budget would freeze the message pump. As in `prepare_offline_blocking`,
        // view ticks and ARA model callbacks are host main threads outside any `HostCallGuard`,
        // so the test is "any host thread".
        if crate::host::on_host_thread() {
            return;
        }
        let started = std::time::Instant::now();
        let deadline = started + OFFLINE_FIRST_BLOCK_BUDGET;
        while std::time::Instant::now() < deadline {
            if self.snapshots.iter().all(|snapshot| snapshot.is_ready()) {
                log::info!(
                    "[capture] offline first block: snapshots ready after {} ms (waited on the render thread)",
                    started.elapsed().as_millis()
                );
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        log::warn!(
            "[capture] offline first block: snapshots still not ready after {} ms; the rest of this pass renders NotReady",
            started.elapsed().as_millis()
        );
    }

    /// Component becomes active (VST3 `setActive(true)` / CLAP `activate`).
    pub fn component_activated(&self) {
        // Build identity: log one line per activation, but only when it changes (edge
        // triggered), so the first activation and a real version change both leave a line.
        let version = hifishifter_kernel::build_info::display_version(env!("CARGO_PKG_VERSION"));
        let dirty = hifishifter_kernel::build_info::dirty();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "build.loaded",
            (version.clone(), dirty),
            || format!("[build] loaded {version} (dirty={dirty})"),
        );
        self.note_component_activated();
        // Preview keeps its cursor across deactivation: reactivation resumes a suspended
        // preview, else clears last round's geometry (else the first block with the same raw
        // is judged Resting and output keeps reading the previous take).
        if !self.resume_processing_preview() {
            self.reset_transport_session("component_activated");
        }
        // WP-6: only register, never enumerate on a host callback. Bulk paste sends 108
        // `setActive` calls and a full track-tree enumeration each is O(N^2); one document-level
        // resync is registered and merged by the next structural-gate tick.
        self.note_instance_activated();
    }

    /// Component becomes inactive (VST3 `setActive(false)` / CLAP `deactivate`).
    pub fn component_deactivated(&self) {
        self.note_component_deactivated();
    }

    /// Processing starts (VST3 `setProcessing(true)` / CLAP `start_processing`).
    ///
    /// `offline_declared` = the host declared offline mode by now (VST3: `process_mode` in
    /// `setupProcessing`; CLAP: `clap.render.set`).
    pub fn processing_started(self: &Arc<Self>, offline_declared: bool) {
        // Every processing pass is a new chance: the offline first-block wait budget resets.
        self.offline_first_block_waited
            .store(false, Ordering::Release);
        // Resume a suspended preview: cursor and pass continue as they were.
        if self.resume_processing_preview() {
            return;
        }
        if !offline_declared {
            return;
        }
        // Second offline-preview entry: some hosts only start previewing at processing start.
        // Same entry as `setup_processing`: try once, no wait, log failures (also the host UI
        // thread, see `prepare_offline_now`).
        if let Err(error) = self.prepare_offline_now("processing_started") {
            crate::log_line(&format!(
                "Offline preparation at processing start deferred: {error}"
            ));
        }
    }

    /// Processing stops (VST3 `setProcessing(false)` / CLAP `stop_processing`).
    pub fn processing_stopped(&self) {
        self.record_processing_stop();
        if self.processing_pass_is_preview() {
            // Preview is only suspended: non-realtime previews may stop processing between
            // chunks, and ending the pass would clear cursor/geometry ("only 1 s recorded").
            self.suspend_processing_preview("processing_stopped");
        } else {
            self.note_processing_stopped();
        }
    }

    /// Host asks to drop cross-block state (CLAP `plugin.reset`). Must not be a no-op: the
    /// session boundary (stream geometry, per-stream position, rung latch, capture clock) would
    /// otherwise be taken as a continuation. Uses the same atomic sequence as
    /// `processing_stopped`, so it is audio-thread safe.
    pub fn processing_reset(&self) {
        self.reset_transport_session("host reset");
    }

    /// Component termination (VST3 `terminate` / CLAP `destroy`): stops workers and releases
    /// the host adapter. Call before destroying the instance: the session actor and prepare
    /// worker hold strong references to this owner and exit only once their mailbox closes.
    pub fn component_terminated(&self) {
        self.stop_editor();
    }
}

#[cfg(test)]
mod tests;
