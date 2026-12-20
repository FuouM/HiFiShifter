//! Shared ORT session builder with consistent optimization policy (whole-clip HNSEP dynamic CPU
//! workspaces do not retain a huge arena; model/DSP and chunking semantics are unchanged).
//!
//! All three ONNX models (NSF-HiFiGAN, FCPE, HNSEP) should use the same
//! optimization stack. GPU acceleration is provided by:
//!   - CoreML EP (Metal / Neural Engine) — macOS ARM64, primary GPU path
//!   - WebGPU EP (Dawn backend)          — Linux x86_64 (Vulkan), macOS (Metal)
//!   - DirectML EP (DX12)                — Windows only
//!
//! On platforms without GPU prebuilt binaries, sessions gracefully fall
//! back to CPU. This module centralizes EP registration so individual
//! vocoder modules don't drift.
//!
//! # Shape policy
//!
//! Sessions keep the models' dynamic axes (`batch`, `time`) **unpinned**.
//! An earlier revision pinned the vocoder's `time` axis to a constant so the
//! CoreML EP could compile the graph, but that made CoreML ~1.7x *slower*
//! than CPU (measured: 10.2 s vs 6.2 s for 47.6 s of audio) and forced every
//! chunk — however short — to be padded up to that constant.  On ONNX Runtime
//! 1.28 the CoreML EP compiles the dynamic graph without help and runs it
//! ~7.7x faster than CPU with bit-comparable output.  See
//! `docs/hifigan-gpu-acceleration.md` for the full measurement table.

use crate::sync::MutexExt;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use serde::Serialize;
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Mel frame count of the vocoder smoke probe: equal to the production inference length
/// (`CHUNK_MAX_FRAMES_DEFAULT` = 512 frames, about 5.9 s @ hop 512 / 44.1 kHz). The coupling is
/// pinned by `vocoder_smoke_probe_matches_the_render_chunk` in `nsf_hifigan_onnx`; see the docs
/// page for why larger is not safer.
pub(crate) const VOCODER_SMOKE_FRAMES: usize = 512;

/// Mel frame count of the pitch detector (FCPE) smoke probe. FCPE has no production chunk length
/// to align with (it analyses the whole segment) and 4096 frames returned in 3.4 s on an
/// integrated GPU, so the value is kept.
const PITCH_SMOKE_FRAMES: usize = 4096;

/// The vocoder probe must be cheaper than the pitch-detection probe. Compile-time assertion.
const _: () = assert!(VOCODER_SMOKE_FRAMES < PITCH_SMOKE_FRAMES);

/// Frame-axis length of the smoke probe (by role). Must satisfy each model's divisibility
/// constraint (HNSEP: `n_frames % 32 == 0`). The whole smoke-helper family is gated to targets
/// with a GPU backend (and `test`, so unit tests pin the convention on any target).
#[cfg(any(
    test,
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn smoke_probe_frames(role: OrtSessionRole) -> usize {
    match role {
        // 32 frames = one complete segment, the minimum legal length for the model.
        OrtSessionRole::Separator => 32,
        OrtSessionRole::Vocoder => VOCODER_SMOKE_FRAMES,
        OrtSessionRole::PitchDetector => PITCH_SMOKE_FRAMES,
        /*
         * GAME encoder 的 `waveform` 不是 mel 帧数，而是采样点；内部还要做
         * 2048 点 STFT + reflect pad。32/256 个采样点会在 `Pad` 阶段直接失败。
         * 1 秒采样既超过窗口长度，又足以覆盖一次真实推理，且不会让自检
         * 变成对整首歌跑一遍。
         */
        OrtSessionRole::Game => crate::game_onnx::GAME_SAMPLE_RATE as usize,
    }
}

/// Smoke test (first-inference warm-up) timeout. A healthy first inference takes 0.15 to 1.7 s
/// (including DML shader compilation); a timeout means the EP is unusable in this process. It must
/// be far below the freeze a user tolerates (the smoke test is inside the build path). Same GPU
/// smoke family as [`smoke_probe_frames`].
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
const SMOKE_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Per-EP smoke timeout: CoreML's MLProgram first inference includes graph compilation (tens of
/// seconds when healthy, so keep it loose); DirectML/WebGPU take seconds, so hangs are caught fast.
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn smoke_test_timeout(ep_name: &str) -> std::time::Duration {
    if ep_name == "CoreML" {
        std::time::Duration::from_secs(60)
    } else {
        SMOKE_TEST_TIMEOUT
    }
}

/// DirectML session creation (commit) timeout. ORT's `commit_from_file` has no timeout API and
/// commit itself can hang after a device switch; on timeout the creation is abandoned and the
/// caller falls back, so a hung commit never holds the global single-flight lock. CoreML does not
/// use this path (its first-inference timeout is relaxed by [`smoke_test_timeout`]).
#[cfg(target_os = "windows")]
fn dml_creation_timeout() -> std::time::Duration {
    SMOKE_TEST_TIMEOUT
}

/// Set once a CoreML smoke test times out or fails hard.  The CoreML EP is
/// then skipped for the rest of the process (WebGPU/CPU take over) so a
/// hung CoreML inference can never block the benchmark or rendering again.
static COREML_DISABLED: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();

/// Set once a WebGPU inference (smoke test or real run) times out.  The
/// WebGPU EP is then skipped for the rest of the process (CPU takes over),
/// mirroring the CoreML latch.  Without it, a timed-out Dawn/Vulkan hang
/// would be retried with a *fresh* WebGPU session after every timeout —
/// each retry costing the full 120 s again (see the vocoder's
/// `disable_hung_ep_and_rebuild`).
static WEBGPU_DISABLED: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();

/// Reader is only referenced by the WebGPU-capable session-build branches
/// (Linux x86_64 / macOS ARM64); gate it like `coreml_disabled` so Windows
/// builds don't see a dead function.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn webgpu_disabled() -> bool {
    WEBGPU_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .load(std::sync::atomic::Ordering::Relaxed)
}

pub fn disable_webgpu(reason: &str) {
    log::warn!("ort_session: disabling WebGPU EP for this process: {reason}");
    WEBGPU_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Bookkeeping of "bad" DirectML devices, per device and not per process (an integrated GPU
/// timeout must not disable the discrete GPU; see the docs page). `devices`: adapter indices
/// known to hang / time out; `all`: whole-process disable when the device cannot be determined
/// (DXGI enumeration failed, DML2 auto selection).
#[cfg(target_os = "windows")]
#[derive(Debug, Default)]
struct DmlDisableState {
    all: bool,
    devices: std::collections::BTreeSet<i32>,
}

#[cfg(target_os = "windows")]
impl DmlDisableState {
    /// Whether the device is marked unusable (`None` = unknown: only the global disable counts).
    fn is_disabled(&self, device: Option<i32>) -> bool {
        self.all || device.is_some_and(|d| self.devices.contains(&d))
    }

    /// Records a failure; returns whether it was usable before (log only on a real flip).
    fn disable(&mut self, device: Option<i32>) -> bool {
        match device {
            Some(d) => self.devices.insert(d),
            None => !std::mem::replace(&mut self.all, true),
        }
    }

    /// Undoes a disable (a benchmark proved the device works); returns whether it was disabled.
    fn enable(&mut self, device: Option<i32>) -> bool {
        match device {
            Some(d) => self.devices.remove(&d),
            None => std::mem::replace(&mut self.all, false),
        }
    }
}

#[cfg(target_os = "windows")]
fn dml_disable_state() -> &'static Mutex<DmlDisableState> {
    static SLOT: OnceLock<Mutex<DmlDisableState>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(DmlDisableState::default()))
}

#[cfg(target_os = "windows")]
fn directml_disabled(device: Option<i32>) -> bool {
    dml_disable_state().lock_or_recover().is_disabled(device)
}

/// Marks a device (`None` = unknown, i.e. all) as unusable. Triggered when the first inference
/// hangs after rebuilding a DirectML session on a device switch; one timeout (<= 10 s) then
/// converges and rendering continues on CPU.
#[cfg(target_os = "windows")]
pub(crate) fn disable_directml(device: Option<i32>, reason: &str) {
    let newly = dml_disable_state().lock_or_recover().disable(device);
    if newly {
        let device_desc = describe_dml_device(device);
        log::error!(
            "ort_session: disabling DirectML for device {device_desc}: {reason}. \
             Rendering continues on CPU for that device; run the benchmark to re-test it."
        );
    }
}

/// No-op on non-Windows: the cross-platform dispatch in `nsf_hifigan_onnx` must be able to name
/// `disable_directml`, or the kernel would not compile on Linux / macOS.
#[cfg(not(target_os = "windows"))]
pub(crate) fn disable_directml(device: Option<i32>, reason: &str) {
    let _ = (device, reason);
}

/// Undoes a device disable (called when a benchmark proves it works). It must be undoable:
/// otherwise rendering stays on CPU until restart even though the benchmark just ran fine.
pub(crate) fn enable_directml(device: Option<i32>) {
    #[cfg(target_os = "windows")]
    {
        let was = dml_disable_state().lock_or_recover().enable(device);
        if was {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session: DirectML re-enabled for device {device_desc} (a diagnostic run completed on it)"
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = device;
}

#[cfg(target_os = "windows")]
fn describe_dml_device(device: Option<i32>) -> String {
    match device {
        Some(id) => format!("#{id}"),
        None => "(auto)".to_string(),
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn coreml_disabled() -> bool {
    COREML_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .load(std::sync::atomic::Ordering::Relaxed)
}

pub fn disable_coreml(reason: &str) {
    log::warn!("ort_session: disabling CoreML EP for this process: {reason}");
    COREML_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Builds a CoreML execution provider with the options that make NSF-HiFiGAN compile reliably on
/// Apple Silicon: `MLProgram` format (more operators), `CPUAndGPU`, dynamic input shapes (static
/// shapes measured ~1.7x slower than CPU), and a persistent model cache (compiling takes tens of
/// seconds).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn build_coreml_ep(role: OrtSessionRole) -> ort::ep::CoreML {
    use ort::ep::coreml::{ComputeUnits, ModelFormat};

    let mut ep = ort::ep::CoreML::default()
        // GPU instead of the Neural Engine: HiFi-GAN's ConvTranspose upsampling layers are known
        // to hang the ANE compiler; CPUAndGPU keeps the model on the Metal GPU.
        .with_compute_units(ComputeUnits::CPUAndGPU)
        /*
         * GAME encoder 的 MLProgram 分区在 `ffn1/ln2/MatMul` 上实测报
         * `Compute MatMul dimension mismatch`；同一个模型用旧的
         * NeuralNetwork 格式可以通过 CoreML 自检，并与 WebGPU 结果一致。
         *
         * 只对 GAME 切换格式：HiFi-GAN 等既有模型继续用 MLProgram，避免
         * 无证据地改变已经稳定的 GPU 路径。
         */
        .with_model_format(if role == OrtSessionRole::Game {
            ModelFormat::NeuralNetwork
        } else {
            ModelFormat::MLProgram
        })
        // Keep FP32 accumulation (HiFi-GAN quality is sensitive to low-precision accumulation).
        .with_low_precision_accumulation_on_gpu(false)
        // Every role keeps the model's dynamic `batch`/`time` axes (static shapes: ~1.7x slower).
        .with_static_input_shapes(false);

    // Cache compiled CoreML programs under ~/Library/Caches/HiFiShifter; without a cache
    // directory, continue (purely an optimization).
    if let Some(home) = std::env::var_os("HOME") {
        let cache = std::path::PathBuf::from(home)
            .join("Library")
            .join("Caches")
            .join("HiFiShifter")
            // Versioned separately from the old ORT 1.24 cache: artifacts of the previous runtime
            // must not be loaded by the new build.
            .join("coreml-ort1.28");
        if std::fs::create_dir_all(&cache).is_ok() {
            // with_model_cache_dir takes `impl ToString`, so convert the PathBuf explicitly.
            ep = ep.with_model_cache_dir(cache.to_string_lossy().into_owned());
        }
    }

    ep
}

/// Runtime override for EP choice. Set by `set_runtime_ep_override()`.
/// Takes precedence over the `HIFISHIFTER_ORT_EP` env var.
static RUNTIME_EP_OVERRIDE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

/// Runtime override for DirectML device ID. Set by `set_runtime_dml_device_id()`.
/// Takes precedence over the `HIFISHIFTER_DML_DEVICE_ID` env var.
static RUNTIME_DML_DEVICE_ID: OnceLock<Mutex<Option<i32>>> = OnceLock::new();

/// EP settings generation, incremented whenever `set_runtime_ep_override` /
/// `set_runtime_dml_device_id` actually change a value. Builders read it before and after a build
/// to detect and discard stale sessions (see each module's `get_or_init_shared_session`).
static EP_SETTINGS_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Current EP settings generation.
pub fn ep_settings_generation() -> u64 {
    EP_SETTINGS_GENERATION.load(Ordering::Acquire)
}

/// Set the runtime EP override. Pass `None` to clear the override.
/// Process-wide switch of async session prewarming (default on). `update_ort_ep` rebuilds ONNX
/// sessions on detached threads; test processes must turn it off because the Windows test runner
/// exits without a shutdown hook and tears the process down while a prewarm thread is mid-build
/// (observed as an access-violation exit). Sessions are still built lazily on first use.
static ASYNC_SESSION_PREWARM: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Turns background session prewarming off/on (see [`ASYNC_SESSION_PREWARM`]).
pub fn set_async_session_prewarm(enabled: bool) {
    ASYNC_SESSION_PREWARM.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Whether background session prewarming may start. Test processes of this crate always turn it
/// off (see [`ASYNC_SESSION_PREWARM`]); hosts call `set_async_session_prewarm(false)` explicitly.
/// The kernel's own test binary has no init point, and stray build threads would steal the global
/// build lease from the lease tests' 5 s budget.
pub fn async_session_prewarm_enabled() -> bool {
    if cfg!(test) {
        return false;
    }
    ASYNC_SESSION_PREWARM.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_runtime_ep_override(ep: Option<String>) {
    let mut guard = RUNTIME_EP_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock_or_recover();
    if guard.as_deref() != ep.as_deref() {
        EP_SETTINGS_GENERATION.fetch_add(1, Ordering::AcqRel);
        *guard = ep;
    }
}

/// Set the runtime DirectML device ID override. Pass `None` to clear.
pub fn set_runtime_dml_device_id(device_id: Option<i32>) {
    let mut guard = RUNTIME_DML_DEVICE_ID
        .get_or_init(|| Mutex::new(None))
        .lock_or_recover();
    if *guard != device_id {
        EP_SETTINGS_GENERATION.fetch_add(1, Ordering::AcqRel);
        *guard = device_id;
    }
}

/// Global single-flight session building (shared by Vocoder / FCPE / HNSEP): only one build
/// (creation + smoke test) at a time, implemented by the preemptible lease of
/// [`acquire_session_build_lock`]. DirectML device creation and first inference must not run
/// concurrently with other DML operations (both fatal concurrencies hang at the driver level).
/// A hang is bounded by the smoke timeout.
///
/// Discipline: while holding this lock never take a module's session container lock (container
/// locks stay at microsecond scale). Per module: quick container check (released) -> build +
/// smoke test under this lock -> container write-back.
///
/// Session build lease: holder ticket (0 = idle); the high bits hold the acquisition time (Unix
/// ms). Not a `Mutex` because a build thread can hang forever at the driver level, which would
/// block every build and render thread; a lease lets later requests preempt a holder far past
/// its lease and log it (see the docs page).
static BUILD_LEASE: OnceLock<AtomicU64> = OnceLock::new();
static LEASE_SEQ: AtomicU64 = AtomicU64::new(1);

/// A holder that has not released (and has no heartbeat progress) for this long is considered
/// stuck and may be preempted. Must bound "worst build + slowest single round" (see the docs
/// page); 240 s leaves 2x margin.
const LEASE_STEAL_AFTER: std::time::Duration = std::time::Duration::from_secs(240);

fn lease() -> &'static AtomicU64 {
    BUILD_LEASE.get_or_init(|| AtomicU64::new(0))
}

fn now_ms() -> u64 {
    // Test hook: lease tests set the "holding duration" to any value to avoid really waiting for
    // the steal threshold. u64::MAX = "not taken over". Only `LEASE_SERIAL`-serialized tests write
    // it; production always uses the monotonic clock below.
    #[cfg(test)]
    {
        let faked = TEST_CLOCK_MS.load(Ordering::Relaxed);
        if faked != u64::MAX {
            return faked;
        }
    }
    process_start().elapsed().as_millis() as u64
}

/// Zero point of `now_ms()`. Tickets are process-local and never persisted, so a monotonic clock
/// is used: a forward clock jump (NTP) would inflate holding time past the steal threshold and
/// wrongly preempt a healthy holder.
fn process_start() -> &'static std::time::Instant {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now)
}

#[cfg(test)]
static TEST_CLOCK_MS: AtomicU64 = AtomicU64::new(u64::MAX);

fn make_ticket() -> u64 {
    ((now_ms() & 0x0000_FFFF_FFFF_FFFF) << 16)
        | (LEASE_SEQ.fetch_add(1, Ordering::Relaxed) & 0xFFFF)
}

fn ticket_ms(ticket: u64) -> u64 {
    ticket >> 16
}

thread_local! {
    /// Ticket held by this thread (0 = none): the re-entrancy criterion. A ticket and not a bool,
    /// because the lease can be preempted; the lease is re-entrant because diagnostic runs hold it
    /// for the whole run (see [`begin_diagnostic_run`]) and call build paths inside.
    static LEASE_HELD: Cell<u64> = const { Cell::new(0) };
}

/// Session build lease guard, released on `Drop`. The ticket's high-bit timestamp is mutable
/// (see [`Self::heartbeat`]), so it is a `Cell`: `Drop` must release with the current ticket.
pub struct SessionBuildLease {
    ticket: Cell<u64>,
    /// Guard obtained by re-entry: the outer scope holds the lease and `Drop` does nothing.
    nested: bool,
}

impl SessionBuildLease {
    /// Moves the "last progress" moment to now. Without it the steal threshold, which reads the
    /// acquisition time, would preempt a legitimate but slow holder (benchmarks take 31-134 s);
    /// with heartbeats "long running" and "stuck" are distinguishable.
    pub fn heartbeat(&self) {
        if self.nested {
            return;
        }
        loop {
            let stored = lease().load(Ordering::Acquire);
            // The lease no longer belongs to us (preempted / released): do not resurrect it.
            if stored != self.ticket.get() {
                return;
            }
            let refreshed = (now_ms() & 0x0000_FFFF_FFFF_FFFF) << 16 | (stored & 0xFFFF);
            if lease()
                .compare_exchange(stored, refreshed, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.ticket.set(refreshed);
                // Refresh the TLS re-entrancy criterion too: it stores the ticket itself, and a
                // stale one would make the next re-entry think the lease is gone.
                LEASE_HELD.with(|held| {
                    if held.get() == stored {
                        held.set(refreshed);
                    }
                });
                return;
            }
        }
    }
}

impl Drop for SessionBuildLease {
    fn drop(&mut self) {
        if self.nested {
            return;
        }
        let _ = lease().compare_exchange(self.ticket.get(), 0, Ordering::AcqRel, Ordering::Acquire);
        // Clear the TLS record only if it holds this guard's ticket: a guard may drop on another
        // thread, or this thread may already hold a newer ticket.
        LEASE_HELD.with(|held| {
            if held.get() == self.ticket.get() {
                held.set(0);
            }
        });
    }
}

/// The two kinds of session build failure: lease busy (transient) and everything else. A type
/// rather than a string: matching on error text was rejected by the structured-error gate
/// `check-ffi-guards.py` (see `scripts/checks/baseline-error-contains.txt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionBuildError {
    /// The global build lease is taken (e.g. by a diagnostic run); waited `waited` in vain.
    Busy {
        /// How long it waited before giving up.
        waited: std::time::Duration,
    },
    /// Other failures (missing model, build failure, invalid config, ...); text is for logs/users.
    Failed(String),
}

impl std::fmt::Display for SessionBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { waited } => write!(
                f,
                "session build lock busy for {waited:?} (another build appears stuck)"
            ),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

impl From<String> for SessionBuildError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for SessionBuildError {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<SessionBuildError> for String {
    fn from(error: SessionBuildError) -> String {
        error.to_string()
    }
}

/// Acquires the global session build lease with a bound (for each module's
/// `get_or_init_shared_session`): warns every 5 s while waiting; after `timeout` returns
/// [`SessionBuildError::Busy`] (that clip fails but the render pass continues and retries next
/// time); a holder past `LEASE_STEAL_AFTER` is preempted (ERROR log).
pub fn acquire_session_build_lock(
    timeout: std::time::Duration,
) -> Result<SessionBuildLease, SessionBuildError> {
    // Re-entry: this thread already holds it => return a non-releasing guard, never wait for
    // ourselves. TLS stores the ticket: if it was stolen (no match), clear the record and compete
    // normally (a bool criterion would hand out an unprotected guard).
    let held = LEASE_HELD.with(Cell::get);
    if held != 0 {
        if lease().load(Ordering::Acquire) == held {
            return Ok(SessionBuildLease {
                ticket: Cell::new(0),
                nested: true,
            });
        }
        LEASE_HELD.with(|held| held.set(0));
    }
    let started = std::time::Instant::now();
    let mut next_log = std::time::Duration::from_secs(5);
    loop {
        let ticket = make_ticket();
        match lease().compare_exchange(0, ticket, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                if started.elapsed() > std::time::Duration::from_secs(1) {
                    log::warn!(
                        "ort_session: acquired the global session build lock after {:?} (a build was in progress)",
                        started.elapsed()
                    );
                }
                LEASE_HELD.with(|held| held.set(ticket));
                return Ok(SessionBuildLease {
                    ticket: Cell::new(ticket),
                    nested: false,
                });
            }
            Err(current) => {
                let held_ms = now_ms().saturating_sub(ticket_ms(current));
                if held_ms > LEASE_STEAL_AFTER.as_millis() as u64 {
                    log::error!(
                        "ort_session: session build lock has been held for {} ms (> {:?}) — the holder is stuck; \
                         stealing the lock so session builds can proceed",
                        held_ms,
                        LEASE_STEAL_AFTER
                    );
                    // Preempted successfully => this thread is the new holder and must hand out
                    // the guard. A `continue` here would see its own ticket next round, CAS(0, ..)
                    // would never succeed and the lease would be stuck on an ownerless ticket
                    // until restart.
                    if lease()
                        .compare_exchange(current, ticket, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        LEASE_HELD.with(|held| held.set(ticket));
                        return Ok(SessionBuildLease {
                            ticket: Cell::new(ticket),
                            nested: false,
                        });
                    }
                    // CAS failed (released / taken by someone else) => fall to the timeout check
                    // and 50 ms sleep below, retry next round with fresh state.
                }
            }
        }
        if started.elapsed() >= timeout {
            log::error!(
                "ort_session: could not acquire the global session build lock within {timeout:?}; \
                 another session build appears to be stuck. Failing this request so rendering can continue."
            );
            return Err(SessionBuildError::Busy { waited: timeout });
        }
        if started.elapsed() >= next_log {
            log::warn!(
                "ort_session: waiting for the global session build lock ({:?} elapsed) — another build is in progress",
                started.elapsed()
            );
            next_log += std::time::Duration::from_secs(5);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// One diagnostic run owns the session-build window exclusively (build + all timed inference).
/// Held for the whole run because both fatal concurrencies (see [`BUILD_LEASE`]) include the
/// inference phase; moving the benchmark to its own thread would turn a rare window into a
/// certain one (see the docs page).
pub struct DiagnosticRun {
    lease: SessionBuildLease,
}

impl DiagnosticRun {
    /// See [`SessionBuildLease::heartbeat`]: call it every round or two of inference.
    pub fn heartbeat(&self) {
        self.lease.heartbeat();
    }
}

/// Starts a diagnostic run, holding the session build lease for the whole run. Fails instead of
/// queueing (waiting two minutes silently is worse than saying one is already running).
pub fn begin_diagnostic_run(label: &'static str) -> Result<DiagnosticRun, String> {
    let lease = acquire_session_build_lock(std::time::Duration::from_secs(20))
        .map_err(|error| format!("another diagnostic is already running: {error}"))?;
    log::info!("ort_session: diagnostic '{label}' holds the session build lease");
    Ok(DiagnosticRun { lease })
}

/// Which prewarm failures do not mean "model unavailable". Prewarm results are cached in each
/// module's `PREWARM` and `is_available() == false` skips the render chain until restart, so a
/// lease timeout ("cannot build now") must not be recorded and may be retried.
pub fn prewarm_verdict(outcome: Result<(), SessionBuildError>) -> Option<Result<(), String>> {
    // Only "lease busy" counts: a diagnostic run holds the lease for its whole run, so prewarm
    // may time out on it ("cannot build now"). The criterion is a type match, not a string.
    let transient = matches!(&outcome, Err(SessionBuildError::Busy { .. }));
    if transient {
        log::info!(
            "[prewarm] session build deferred (a diagnostic is running); it will be built on demand"
        );
        None
    } else {
        Some(outcome.map_err(|error| error.to_string()))
    }
}

/// Resolve the DirectML device ID to use, in priority order:
/// 1. Runtime override (set via UI/settings) — **only when the user pinned a GPU**
/// 2. `HIFISHIFTER_DML_DEVICE_ID` env var
/// 3. Auto-detect via DXGI: pick the GPU with most VRAM
///
/// # Device indices belong to this process, they are not identities
///
/// The step-1 runtime override is resolved by [`dml_device_index_for_key`] from the stable PCI
/// identity (`vendor:device`, see `dml_adapters::DmlAdapterInfo::stable_key`); what we get here
/// is this process's current DXGI index. The app and the VEGAS plugin process were measured with
/// swapped indices, so persisting an index would point one setting at two different cards.
///
/// Always returns an explicit device_id. This uses `with_device_id(n)`
/// which calls `SessionOptionsAppendExecutionProvider_DML` (old API).
/// The newer `SessionOptionsAppendExecutionProvider_DML2` (used by
/// filter/preference options when device_id is None) has been observed
/// to create DML devices with significantly worse performance on
/// Ada Lovelace (RTX 4060) GPUs despite passing HighPerformance hints.
/// The old API with explicit device_id performs consistently across
/// all GPU architectures tested (Ampere, Ada, Pascal).
// DirectML is a Windows-only EP: its only callers are the Windows session builders below, so it
// is not compiled elsewhere (dead code on CI).
#[cfg(target_os = "windows")]
fn resolve_dml_device_id() -> Option<i32> {
    // 1. Runtime override (set via UI/settings) — already resolved to this
    //    process's DXGI index by `ui_settings_apply` (see `dml_device_index_for_key`).
    if let Some(id) = RUNTIME_DML_DEVICE_ID
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| *g)
    {
        log::warn!("ort_session: DirectML device_id={id} (from the stored adapter key)");
        return Some(id);
    }
    // 2. Env var — explicit override, honoured for every choice.
    if let Ok(val) = std::env::var("HIFISHIFTER_DML_DEVICE_ID") {
        if let Ok(id) = val.trim().parse::<i32>() {
            log::warn!("ort_session: HIFISHIFTER_DML_DEVICE_ID={id}");
            return Some(id);
        }
    }
    // 3. Auto-detect: pick the GPU with most VRAM.
    let adapters = crate::dml_adapters::enumerate_dml_adapters().adapters;
    if let Some(best) = adapters.first() {
        let device_id = best.device_id as i32;
        log::warn!(
            "ort_session: auto-detected DML device_id={device_id} name='{}' vram={}MB",
            best.name,
            best.dedicated_video_memory_mb
        );
        return Some(device_id);
    }
    // 4. No DXGI adapters — must rely on DML2 as last resort
    None
}

/// Which device DirectML lands on under the current settings (`None` = non-Windows, or no DXGI
/// adapter). Diagnostics must report the card actually used (a hard-coded device 0 contradicted
/// the real session on device 1).
pub fn effective_dml_device_id() -> Option<i32> {
    #[cfg(target_os = "windows")]
    {
        resolve_dml_device_id()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Resolves the persisted stable device identity (`vendor:device`) into this process's DXGI
/// index. It can only happen after enumeration and must be done once per process (indices differ
/// between the app and the plugin process: `1` is the RTX 3050 in the app and the Intel UHD in the
/// plugin). Not found (card swapped / eGPU unplugged) returns `None` with a log line and the
/// caller falls back to auto detection (largest VRAM).
pub fn dml_device_index_for_key(key: &str) -> Option<i32> {
    #[cfg(target_os = "windows")]
    {
        let adapters = crate::dml_adapters::enumerate_dml_adapters().adapters;
        match adapters.iter().find(|a| a.stable_key() == key) {
            Some(adapter) => {
                log::warn!(
                    "ort_session: stored DirectML adapter {key} ('{}') is device_id={} in this process",
                    adapter.name,
                    adapter.device_id
                );
                Some(adapter.device_id as i32)
            }
            None => {
                log::warn!(
                    "ort_session: stored DirectML adapter {key} is not present on this system — falling back to auto-detect"
                );
                None
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = key;
        None
    }
}

/// Default EP for each role when nothing is explicitly configured. Only HNSEP (Separator)
/// deviates (CPU): CoreML wins on short clips (1.29x at 2 s, ~2.0-2.4x up to 45 s) but degrades
/// past ~45-50 s (0.75x at 50 s, 0.65x at 60 s), so users opt in with
/// `HIFISHIFTER_HNSEP_ORT_EP=coreml`.
///
/// TODO: pick the EP by input length (CPU above ~40 s), or find the root cause of
/// the CoreML long-input regression, and then flip this default.
///
/// Measurements and methodology: `docs/hifigan-gpu-acceleration.md` §4.1.
fn default_ep_for_role(role: OrtSessionRole) -> &'static str {
    match role {
        OrtSessionRole::Separator => "cpu",
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector | OrtSessionRole::Game => "auto",
    }
}

/// Resolve the EP choice for one model, in priority order:
/// 1. Per-model env var (e.g. `HIFISHIFTER_HNSEP_ORT_EP=coreml`) — an
///    explicit, per-model request always wins, including for HNSEP.
/// 2. The process-wide runtime override (set only by the UI settings; the
///    benchmark passes its EP as an argument instead — see
///    [`build_ort_session_with_ep`]).
/// 3. The global `HIFISHIFTER_ORT_EP` env var.
/// 4. The role's default (see [`default_ep_for_role`]).
fn ep_choice_for_role(role: OrtSessionRole) -> String {
    // A CPU-only pin outranks every other preference: the UI default `"auto"` is pushed into
    // `RUNTIME_EP_OVERRIDE` on the first `ui_settings_apply::apply()` and would replace the pin.
    if cpu_only_mode() {
        return "cpu".to_string();
    }

    // 1. Per-model env var — highest priority so a user can opt any single
    //    model (including HNSEP) onto the GPU even though its default is CPU.
    let role_env = match role {
        OrtSessionRole::Vocoder => "HIFISHIFTER_HIFIGAN_ORT_EP",
        OrtSessionRole::PitchDetector => "HIFISHIFTER_FCPE_ORT_EP",
        OrtSessionRole::Separator => "HIFISHIFTER_HNSEP_ORT_EP",
        OrtSessionRole::Game => "HIFISHIFTER_GAME_ORT_EP",
    };
    if let Ok(val) = std::env::var(role_env) {
        let v = val.trim().to_ascii_lowercase();
        if !v.is_empty() {
            return v;
        }
    }

    // 2. Runtime override (set via UI or benchmark)
    if let Some(ov) = RUNTIME_EP_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone())
    {
        let ov = ov.to_ascii_lowercase();
        // HNSEP stays on its default unless the request names a concrete EP,
        // because its per-clip GPU gain does not repay the compile cost.
        if !matches!(role, OrtSessionRole::Separator)
            || !matches!(ov.as_str(), "auto" | "gpu" | "directml")
        {
            return ov;
        }
    }

    // 3. Global env var, else 4. the role default.
    global_env_ep_choice().unwrap_or_else(|| default_ep_for_role(role).to_string())
}

/// The global `HIFISHIFTER_ORT_EP` env var, normalised, when it is set to a
/// non-empty value.  `None` means "no global preference configured".
fn global_env_ep_choice() -> Option<String> {
    std::env::var("HIFISHIFTER_ORT_EP")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

/// True when the process is explicitly pinned to CPU-only inference (`HIFISHIFTER_ORT_EP=cpu`,
/// used by headless CI runners and audio hosts). A pin means no GPU provider is probed and no GPU
/// session is built: neither the runtime override nor `diagnose_available_providers()` may bring
/// up Dawn/Tint (its threads corrupted the heap on a Lavapipe-only runner).
pub fn cpu_only_mode() -> bool {
    global_env_ep_choice().as_deref() == Some("cpu")
}

/// Registers the alternative ORT backend used on Intel macOS (`ort-sys` ships no x86_64-apple
/// binary, so `ort-tract` supplies the API). `ort::api()` panics until `ort::set_api` installs one;
/// `set_api` is a process-global one-shot, so calling it at every ORT entry point is harmless and
/// the `Once` avoids rebuilding the function table.
pub(crate) fn ensure_ort_backend() {
    register_alternative_backend();
}

#[cfg(any(
    all(target_os = "macos", target_arch = "x86_64"),
    all(target_os = "android", target_arch = "x86_64")
))]
fn register_alternative_backend() {
    static BACKEND: std::sync::Once = std::sync::Once::new();
    BACKEND.call_once(|| {
        ort::set_api(ort_tract::api());
        log::info!(
            "[ort] registered the ort-tract CPU backend (no native ORT binary for this target)"
        );
    });
}

/// On every other target `ort` links the native ONNX Runtime directly, so
/// there is no alternative API to install.
#[cfg(not(any(
    all(target_os = "macos", target_arch = "x86_64"),
    all(target_os = "android", target_arch = "x86_64")
)))]
fn register_alternative_backend() {}

/// The global env var, defaulting to `"auto"`.  Only used for diagnostics.
fn env_ep_choice() -> String {
    global_env_ep_choice().unwrap_or_else(|| "auto".to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtSessionRole {
    /// NSF-HiFiGAN vocoder — full GPU budget, aggressive optimizations.
    Vocoder,
    /// FCPE pitch analysis — smaller model, share GPU with vocoder.
    PitchDetector,
    /// HNSEP harmonic+noise separation — medium model, share GPU with vocoder.
    Separator,
    /// GAME note segmenter — five linked ONNX graphs.
    Game,
}

// ── EP registration helpers ──────────────────────────────────────────────

/// Tries to register the WebGPU EP (Dawn: Vulkan on Linux, Metal on macOS) on a session builder.
/// Not compiled on Windows (Dawn/D3D12 can crash during device initialization; Windows uses
/// DirectML). On WSL2 it falls back to CPU if Dawn finds no usable Vulkan device.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn try_register_webgpu_ep(
    builder: ort::session::builder::SessionBuilder,
    _role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    // Detect WSL2 for diagnostic purposes
    let is_wsl = is_wsl2();

    // On Linux, Dawn uses Vulkan: configure it explicitly and disable features that misbehave on
    // software renderers. On Windows Dawn auto-selects D3D12 and no backend is forced (a wrong
    // option string can crash Dawn).
    //
    // IMPORTANT: registration calls into Dawn native code and can crash at the C level; the
    // catch_unwind below cannot catch SIGSEGV, so never auto-probe WebGPU on Windows.
    let wgpu = {
        let result = std::panic::catch_unwind(|| {
            if cfg!(target_os = "linux") {
                ort::ep::WebGPU::default()
                    .with_dawn_backend_type(ort::ep::webgpu::DawnBackendType::Vulkan)
                    .with_validation_mode(ort::ep::webgpu::ValidationMode::Disabled)
                    .with_enable_graph_capture(false)
                    .build()
            } else {
                ort::ep::WebGPU::default().build()
            }
        });
        match result {
            Ok(ep) => ep,
            Err(panic) => {
                let msg = format!(
                    "WebGPU EP build panicked: {}",
                    panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
                );
                log::warn!("ort_session: {msg}");
                return Err(msg);
            }
        }
    };

    let wsl_note = if is_wsl {
        " (WSL2: Vulkan may not be available; ensure mesa-vulkan-drivers are installed)"
    } else {
        ""
    };

    // Wrap the actual EP registration in catch_unwind as well.
    // Dawn init happens inside with_execution_providers() → register().
    let register_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.with_execution_providers([wgpu.clone()])
    }));

    match register_result {
        Ok(Ok(b)) => {
            log::info!("ort_session: WebGPU EP registered successfully{wsl_note}");
            Ok((b, "webgpu"))
        }
        Ok(Err(e)) => {
            let msg = format!("WebGPU EP registration failed: {e}{wsl_note}");
            log::error!("ort_session: {msg}");
            Err(msg)
        }
        Err(panic) => {
            let msg = format!(
                "WebGPU EP registration panicked (likely Dawn/D3D12 init crash): {}{wsl_note}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::warn!("ort_session: {msg}");
            log_vulkan_diagnostics();
            Err(msg)
        }
    }
}

/// Stub: WebGPU EP not compiled on this platform (Windows, Linux ARM64, macOS x86_64).
/// On these platforms, DirectML (Windows) or CPU fallback is used instead.
#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
#[allow(dead_code)] // call sites live in linux-x86_64 / macos-ARM64 branches only
fn try_register_webgpu_ep(
    builder: ort::session::builder::SessionBuilder,
    _role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    let _ = (builder, _role);
    Err("WebGPU EP is not compiled on this platform. Use DirectML (Windows) or CPU.".to_string())
}

/// Tries to register the CoreML EP on a session builder (macOS ARM64): the primary GPU path on
/// Apple Silicon, using Core ML instead of Dawn/WebGPU.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn try_register_coreml_ep(
    builder: ort::session::builder::SessionBuilder,
    role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    let build_result = std::panic::catch_unwind(|| build_coreml_ep(role).build());
    let ep = match build_result {
        Ok(ep) => ep,
        Err(panic) => {
            let msg = format!(
                "CoreML EP build panicked: {}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::error!("ort_session: {msg}");
            return Err(msg);
        }
    };

    let register_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.with_execution_providers([ep.clone()])
    }));

    match register_result {
        Ok(Ok(b)) => {
            log::info!("ort_session: CoreML EP registered successfully");
            Ok((b, "coreml"))
        }
        Ok(Err(e)) => {
            let msg = format!("CoreML EP registration failed: {e}");
            log::error!("ort_session: {msg}");
            Err(msg)
        }
        Err(panic) => {
            let msg = format!(
                "CoreML EP registration panicked: {}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::warn!("ort_session: {msg}");
            Err(msg)
        }
    }
}

/// Whether we run under WSL2 (no native hardware Vulkan; GPU access is D3D12 passthrough via
/// /dev/dxg, and Mesa Lavapipe is slow with limited SPIR-V support).
#[allow(dead_code)] // call sites live in linux-x86_64-only branches
fn is_wsl2() -> bool {
    if cfg!(target_os = "linux") {
        if let Ok(version) = std::fs::read_to_string("/proc/version") {
            return version.to_lowercase().contains("microsoft")
                || version.to_lowercase().contains("wsl");
        }
    }
    false
}

/// Emit diagnostic info about the Vulkan environment. Helps debug
/// WebGPU/Dawn initialization failures, especially in WSL2 where
/// Vulkan ICD availability is limited.
#[allow(dead_code)] // call sites live in linux-x86_64-only branches
fn log_vulkan_diagnostics() {
    // Check for Vulkan ICDs
    for icd_dir in ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"] {
        if let Ok(entries) = std::fs::read_dir(icd_dir) {
            log::warn!(
                "ort_session: vulkan ICD dir {icd_dir}: {} entries",
                entries.count()
            );
        }
    }
    // Check if /dev/dxg is present (WSL2 D3D12 passthrough)
    if std::path::Path::new("/dev/dxg").exists() {
        log::warn!("ort_session: WSL2 D3D12 passthrough (/dev/dxg) is available — WebGPU/Dawn cannot use this on Linux (Vulkan backend only)");
    }
    if is_wsl2() {
        log::warn!("ort_session: WSL2 detected — Vulkan hardware acceleration is not available from the Windows GPU driver.");
        log::warn!("ort_session: Only Mesa Lavapipe (software Vulkan) may be available, which is slow and may lack required Dawn features.");
        log::warn!("ort_session: For GPU acceleration on WSL2, use the Windows build of HiFiShifter with DirectML instead.");
    }
}

/// Tries to register the DirectML EP (DirectX 12, Windows only) on a session builder. Registers
/// both DirectML and CPU explicitly so the partitioner plans the full EP assignment upfront and
/// produces fewer partition boundaries.
#[cfg(target_os = "windows")]
fn try_register_directml_ep(
    builder: ort::session::builder::SessionBuilder,
    role: OrtSessionRole,
    device_id: Option<i32>,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    // The device index is resolved by the caller: the disable latch is per device, so both must
    // be the same value.
    let dml = if let Some(id) = device_id {
        log::warn!("ort_session[{role:?}]: DirectML device_id={id} (old API)");
        ort::ep::DirectML::default().with_device_id(id).build()
    } else {
        // Last resort: no DXGI adapters found, fall back to DML2
        log::warn!("ort_session[{role:?}]: DirectML auto-select (DML2 fallback)");
        ort::ep::DirectML::default()
            .with_performance_preference(ort::ep::directml::PerformancePreference::HighPerformance)
            .with_device_filter(ort::ep::directml::DeviceFilter::Gpu)
            .build()
    };
    builder
        .with_execution_providers([dml])
        .map(|b| (b, "directml"))
        .map_err(|e| format!("enable DirectML EP failed: {e}"))
}

/// Builds an ORT session with the full optimization policy (all three models call this).
/// EP priority for choice="auto": Windows DirectML then CPU; Linux WebGPU then CPU; macOS ARM64
/// CoreML, WebGPU, then CPU. WebGPU on Windows only when explicitly selected (Dawn/D3D12 probing
/// can crash). Returns `(Session, selected_ep_name)`.
pub fn build_ort_session(
    onnx_path: &Path,
    role: OrtSessionRole,
) -> Result<(Session, String), String> {
    build_ort_session_with_ep(onnx_path, role, None)
}

/// Same as [`build_ort_session`] but with an explicit EP and no process-level setting changed
/// (the benchmark must not touch `RUNTIME_EP_OVERRIDE`, whose setter advances
/// `EP_SETTINGS_GENERATION` and would make the render side rebuild its sessions).
pub fn build_ort_session_with_ep(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_override: Option<&str>,
) -> Result<(Session, String), String> {
    build_session_inner(onnx_path, role, ep_override, false)
        .map(|(session, ep, _device)| (session, ep))
}

/// One-off session for diagnostics / benchmarks, with the DirectML device it actually landed on.
pub struct DiagnosticSession {
    pub session: Session,
    /// The EP actually in effect (`"directml"` / `"cpu"` / ...).
    pub ep: String,
    /// DirectML device the session was built on (`None` for non-DirectML sessions).
    pub dml_device_id: Option<i32>,
}

/// Builds a diagnostic session: explicit EP, ignoring the process-level DirectML disable latch
/// (the benchmark's whole point is to answer "does this card work"; a latch-blocked run silently
/// got a CPU session). After a successful run, callers should undo the latch with
/// [`enable_directml`].
pub fn build_diagnostic_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep: &str,
) -> Result<DiagnosticSession, String> {
    let (session, ep, dml_device_id) = build_session_inner(onnx_path, role, Some(ep), true)?;
    Ok(DiagnosticSession {
        session,
        ep,
        dml_device_id,
    })
}

/// The actual session build. `bypass_disable_latch` is only set by [`build_diagnostic_session`]:
/// the render path must honor "this device hung before", the diagnostic path must re-verify it.
fn build_session_inner(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_override: Option<&str>,
    bypass_disable_latch: bool,
) -> Result<(Session, String, Option<i32>), String> {
    // Non-Windows has no DirectML latch; the parameter keeps call sites the same shape.
    #[cfg(not(target_os = "windows"))]
    let _ = bypass_disable_latch;
    ensure_ort_backend();
    let choice = if cpu_only_mode() {
        // Explicit overrides must not bypass the process-wide CPU-only pin either.
        "cpu".to_string()
    } else {
        match ep_override {
            Some(ep) => ep.trim().to_ascii_lowercase(),
            None => ep_choice_for_role(role),
        }
    };

    // Only an explicit "cpu" choice short-circuits here (HNSEP's default is "cpu", but a per-model
    // override such as HIFISHIFTER_HNSEP_ORT_EP=coreml must reach the GPU path).
    if choice == "cpu" {
        return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
    }

    // ── Windows: DirectML first (proven stable, no crash risk) ─────────
    #[cfg(target_os = "windows")]
    if choice == "auto" || choice == "directml" || choice == "gpu" {
        // Resolve the device once: the latch is per device, so building and bookkeeping must use
        // the same value.
        let device = resolve_dml_device_id();
        if !bypass_disable_latch && directml_disabled(device) {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session[{role:?}]: DirectML is disabled for device {device_desc} in this process (an earlier first inference timed out) — using CPU. Run the benchmark to re-test that device."
            );
            return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
        }
        // DirectML strict mode first, then with fallback. GAME's estimator deliberately places
        // some nodes on CPU and strict mode crashes ORT's partitioner natively, so that graph is
        // built directly with CPU fallback (as HachiTune does).
        if role != OrtSessionRole::Game {
            match build_dml_session_inner(onnx_path, role, &choice, true, device) {
                Ok((session, ep)) => return Ok((session, ep, device)),
                // Not ERROR: this is the result of a policy attempt, not a failure. Strict mode
                // needs the whole graph on DirectML and is rejected by any CPU-only node; the
                // fallback build right after usually succeeds, so logging ERROR would mislead.
                Err(e) => log::info!(
                    "ort_session[{role:?}]: strict DirectML unavailable, using DirectML with CPU fallback: {e}"
                ),
            }
        }
        // A smoke timeout marks the device unusable (see disable_directml): the second attempt
        // skips building and goes to CPU, avoiding a second timeout freeze.
        if !bypass_disable_latch && directml_disabled(device) {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session[{role:?}]: DirectML disabled for device {device_desc} after strict-attempt timeout — using CPU"
            );
            return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
        }
        match build_dml_session_inner(onnx_path, role, &choice, false, device) {
            Ok((session, ep)) => return Ok((session, ep, device)),
            Err(e) => log::error!("ort_session[{role:?}]: DirectML with fallback failed: {e}"),
        }
    }

    // ── Windows: WebGPU not compiled (uses DirectML instead) ──────────
    #[cfg(target_os = "windows")]
    if choice == "webgpu" {
        log::warn!("ort_session[{role:?}]: WebGPU is not available on Windows. Use DirectML ('auto' or 'directml' or 'gpu') for GPU acceleration, or 'cpu' for CPU-only.");
        // Fall through to CPU below.
    }

    // ── Linux x86_64: WebGPU first, then CPU ───────────────────────────
    // NOTE: Linux ARM64 has no webgpu feature (no prebuilt ORT for aarch64+wgpu). WSL2 is skipped
    // because Dawn/Vulkan init hangs at shutdown.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if (choice == "auto" || choice == "webgpu" || choice == "gpu") && !is_wsl2() {
        if webgpu_disabled() {
            log::warn!(
                "ort_session[{role:?}]: WebGPU is disabled in this process (an earlier inference timed out) — using CPU. Run the benchmark to re-test."
            );
        } else {
            match Session::builder() {
                Ok(builder) => match try_register_webgpu_ep(builder, role) {
                    Ok((b, ep)) => {
                        let session = build_gpu_session_finalize(b, onnx_path, role, "WebGPU")?;
                        return Ok((session, ep.to_string(), None));
                    }
                    Err(e) => {
                        log::warn!("ort_session[{role:?}]: WebGPU unavailable — {e}");
                        log_vulkan_diagnostics();
                    }
                },
                Err(e) => {
                    log::error!(
                        "ort_session[{role:?}]: failed to create session builder for WebGPU — {e}"
                    );
                    log_vulkan_diagnostics();
                }
            }
        }
    }

    // ── Fallback: CPU ──────────────────────────────────────────────────
    // macOS ARM64: CoreML (Neural Engine/GPU) first, WebGPU fallback, then CPU.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if choice == "auto"
        || choice == "coreml"
        || choice == "webgpu"
        || choice == "gpu"
        || choice == "directml"
    {
        // CoreML is the primary GPU path on Apple Silicon; an explicit "webgpu" selection skips it.
        // Dynamic `batch`/`time` axes are kept deliberately (pinning `time` was ~1.7x slower).
        if choice != "webgpu" && !coreml_disabled() {
            match Session::builder() {
                Ok(builder) => {
                    match try_register_coreml_ep(builder, role) {
                        Ok((b, ep)) => {
                            match build_gpu_session_finalize(b, onnx_path, role, "CoreML") {
                            Ok(session) => return Ok((session, ep.to_string(), None)),
                            Err(e) => log::error!(
                                "ort_session[{role:?}]: CoreML session creation failed (will try WebGPU): {e}"
                            ),
                        }
                        }
                        Err(e) => log::error!("ort_session[{role:?}]: CoreML unavailable: {e}"),
                    }
                }
                Err(e) => log::error!(
                    "ort_session[{role:?}]: failed to create session builder for CoreML: {e}"
                ),
            }
        }
        if !webgpu_disabled() {
            match Session::builder() {
                Ok(builder) => match try_register_webgpu_ep(builder, role) {
                    Ok((b, ep)) => match build_gpu_session_finalize(b, onnx_path, role, "WebGPU") {
                        Ok(session) => return Ok((session, ep.to_string(), None)),
                        Err(e) => log::error!(
                            "ort_session[{role:?}]: WebGPU session creation failed (will try CPU): {e}"
                        ),
                    },
                    Err(e) => log::error!("ort_session[{role:?}]: WebGPU unavailable: {e}"),
                },
                Err(e) => {
                    log::error!(
                        "ort_session[{role:?}]: failed to create session builder for WebGPU: {e}"
                    )
                }
            }
        } else {
            log::warn!(
                "ort_session[{role:?}]: WebGPU is disabled in this process (an earlier inference timed out) — using CPU. Run the benchmark to re-test."
            );
        }
    }

    build_cpu_session(onnx_path, role, &choice).map(|(session, ep)| (session, ep, None))
}

/// Runs a minimal inference through a newly created GPU session to verify the EP can really
/// execute (it may register fine yet fail at runtime on WSL2 / Lavapipe / headless systems), so
/// we can fall back to CPU early.
///
/// Same family as [`smoke_probe_frames`]: all call sites are in GPU build branches; targets
/// without a GPU backend do not compile it (avoids dead-code warnings).
#[cfg(any(
    target_os = "windows",
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn smoke_test_gpu_session(
    mut session: Session,
    role: OrtSessionRole,
    ep_name: &str,
    // DirectML device index: timeouts are booked per device (`None` = non-DirectML session).
    dml_device: Option<i32>,
) -> Result<Session, String> {
    // Non-Windows has no DirectML; the placeholder keeps the call signature the same.
    #[cfg(not(target_os = "windows"))]
    let _ = dml_device;
    use ort::value::{Tensor, ValueType};

    // Step logs: if the smoke test hangs (historically it held the global build lock forever),
    // these marks show which step.
    let smoke_started = std::time::Instant::now();
    log::warn!("ort_session[{role:?}]: smoke stage=begin ep={ep_name}");

    // Collect f32 tensor input metadata first so the `session` borrow ends
    // before the session is moved into the helper thread below.
    let mut plans: Vec<(String, Vec<usize>, ort::value::TensorElementType)> = Vec::new();
    for input in session.inputs() {
        let input_name = input.name().to_string();
        let (tensor_ty, shape) = match input.dtype() {
            ValueType::Tensor { ty, shape, .. } => (ty, shape),
            _ => continue,
        };
        /*
         * GAME 的 maskT / maskN 是 Bool。只给 Float32 造探针会让这些输入
         * 缺失，CoreML/WebGPU 自检必然报 `Missing Input: maskN` 并回退 CPU。
         * 自检必须按模型声明的 dtype 造张量，否则“EP 不可用”的结论是假的。
         */
        /*
         * GAME 的 `language` / `radius` 是 Int64 标量或向量。漏掉 Int64 会让
         * 自检缺少真实模型要求的输入，CoreML/WebGPU 被误判为不可用。
         */
        if !matches!(
            *tensor_ty,
            ort::value::TensorElementType::Float32
                | ort::value::TensorElementType::Bool
                | ort::value::TensorElementType::Int64
        ) {
            continue;
        }
        /*
         * 空 shape 是**合法标量**（GAME 的 threshold/radius）。以前这里跳过
         * 零维输入，导致自检缺少模型要求的标量，EP 自检必然失败。
         * 只有形状里真的含 0 才跳过。
         */
        if shape.contains(&0) {
            continue;
        }
        // Replace dynamic dimensions (-1): dim 0 -> 1 (batch), others -> the role's probe length
        // (tiny values collide with the model's fixed intermediate shapes in ORT's buffer reuse).
        let fallback_dim = smoke_probe_frames(role) as i64;
        /*
         * GAME 的 `waveform` 是原始采样轴，其它输入是 10ms 帧轴（`T` / `N`）。
         * 不能把 44.1k 采样长度套到 `maskT` 等帧轴上：那会被自检构造出
         * 44100 帧的巨型跨步张量，既慢又会与模型内部的序列形状错配。
         */
        /*
         * 44.1k / 441 采样一个 10ms 帧，因此只取 1/100 秒的帧轴；
         * `waveform` 是采样轴，保留完整 1 秒。两者差 100 倍，不能共用。
         */
        let game_frame_dim = ((fallback_dim as f64) / 100.0).floor().max(128.0) as i64;
        let test_shape: Vec<usize> = shape
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                if d > 0 {
                    d as usize
                } else if i == 0 {
                    1
                } else {
                    (if role == OrtSessionRole::Game && input_name != "waveform" {
                        game_frame_dim
                    } else {
                        fallback_dim
                    }) as usize
                }
            })
            .collect();
        plans.push((input_name, test_shape, *tensor_ty));
    }
    log::warn!(
        "ort_session[{role:?}]: smoke stage=inputs_planned count={} elapsed_ms={}",
        plans.len(),
        smoke_started.elapsed().as_millis()
    );
    let mut input_pairs: Vec<(String, ort::value::Value)> = Vec::with_capacity(plans.len());
    for (name, test_shape, tensor_ty) in plans {
        let total: usize = test_shape.iter().product::<usize>().max(1);
        // Use a non-zero f0 (440 Hz): an all-zero f0 produces a zero-sized tensor in the Pad
        // "pads" input that crashes ORT's buffer reuse.
        let tensor: ort::value::Value = if tensor_ty == ort::value::TensorElementType::Bool {
            Tensor::from_array((test_shape, vec![true; total].into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        } else if tensor_ty == ort::value::TensorElementType::Int64 {
            // GAME `language` defaults to English id 1; `radius` uses the production default 2.
            let fill = if name == "language" { 1i64 } else { 2i64 };
            Tensor::from_array((test_shape, vec![fill; total].into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        } else {
            let fill = if name == "f0" { 440.0f32 } else { 0.0f32 };
            let data: Vec<f32> = vec![fill; total];
            Tensor::from_array((test_shape, data.into_boxed_slice()))
                .map_err(|e| format!("smoke test: tensor '{name}' creation failed: {e}"))?
                .into()
        };
        input_pairs.push((name, tensor));
    }

    if input_pairs.is_empty() {
        log::warn!("ort_session[{role:?}]: GPU smoke test skipped (no f32 tensor inputs)");
        return Ok(session);
    }

    // CoreML can hang on its first inference (MLProgram compilation is deferred to the first
    // run), and a fresh DML session may hang after a device switch: run the smoke test on a
    // helper thread with a timeout and return an error so the caller falls back. A DirectML
    // timeout also marks DirectML unusable for the process (see disable_directml).
    log::warn!(
        "ort_session[{role:?}]: smoke stage=tensors_ready elapsed_ms={} — spawning inference thread",
        smoke_started.elapsed().as_millis()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let timeout = smoke_test_timeout(ep_name);
    // NEVER join this thread: the thread sends results and the session through a channel and can
    // end; its exit cleanup (TLS, thread-local allocators, per-thread D3D12 state) can hang, and a
    // join would then hold the global session build lock forever and freeze every build, render
    // and shutdown. The handle is dropped (detached); a hung exit leaks only a useless thread.
    let _run_thread = std::thread::spawn(move || {
        // Scoped so SessionOutputs (which borrow the session) drop before the session moves back.
        let result = {
            let outputs = session.run(input_pairs);
            outputs.map(|_| ())
        };
        let _ = tx.send((result, session));
    });

    match rx.recv_timeout(timeout) {
        Ok((result, session)) => {
            log::warn!(
                "ort_session[{role:?}]: smoke stage=inference_returned elapsed_ms={}",
                smoke_started.elapsed().as_millis()
            );
            match result {
                Ok(_) => {
                    // Success case: info, not error (a working EP is healthy).
                    log::info!("ort_session[{role:?}]: {ep_name} smoke test passed - EP is functional");
                    Ok(session)
                }
                Err(e) => Err(format!(
                    "{ep_name} inference is not functional on this system.                      The EP registered but compute shader execution failed: {e}.                      Falling back to CPU."
                )),
            }
        }
        Err(_) => {
            log::error!(
                "ort_session[{role:?}]: smoke stage=timeout elapsed_ms={} (inference did not return within {timeout:?})",
                smoke_started.elapsed().as_millis()
            );
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            disable_coreml(&format!(
                "{ep_name} smoke test exceeded {timeout:?} (first inference hung)"
            ));
            #[cfg(target_os = "windows")]
            if ep_name == "DirectML" {
                // Disable this device only (an integrated GPU must not kill the discrete one).
                disable_directml(
                    dml_device,
                    &format!("DirectML smoke test exceeded {timeout:?} (first inference hung)"),
                );
            }
            Err(format!(
                "{ep_name} smoke test timed out after {timeout:?}.                  The EP registered but the first inference did not complete.                  Falling back to WebGPU/CPU."
            ))
        }
    }
}

/// Finalize a GPU session (CoreML / WebGPU) with appropriate optimization
/// settings, then smoke-test it so broken GPU backends fall back to CPU early.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn build_gpu_session_finalize(
    mut builder: ort::session::builder::SessionBuilder,
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_name: &str,
) -> Result<Session, String> {
    let model_name = onnx_path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    log::warn!(
        "ort_session[{role:?}]: model={model_name} ep={ep_name} (global_env={})",
        env_ep_choice(),
    );

    let coreml_session = ep_name == "CoreML";
    builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        // CoreML MLProgram sessions have their own execution queues.  ORT's
        // CPU memory-pattern/parallel-execution optimizers have been observed
        // to leave CoreML sessions stuck on repeated runs, so disable both for
        // CoreML and let Apple's runtime manage its buffers.
        .with_memory_pattern(!coreml_session)
        .map_err(|e| format!("set memory pattern failed: {e}"))?
        .with_parallel_execution(!coreml_session)
        .map_err(|e| format!("set parallel execution failed: {e}"))?;

    // CoreML keeps ORT's default (`0`): the reference benchmark of the
    // dynamic-shape CoreML session was taken with this setting and it is the
    // configuration the ~59x rtf was measured on.
    let threads = if coreml_session {
        0
    } else {
        cpu_intra_threads(role)
    };
    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let mut session = builder.commit_from_file(onnx_path).map_err(|e| {
        let msg = format!("load onnx into {ep_name} ort session failed: {e}");
        log::warn!("ort_session[{role:?}]: {msg}");
        msg
    })?;
    let create_ms = t_create.elapsed().as_millis();

    log::warn!(
        "ort_session[{role:?}]: created session ep={ep_name} intra_threads={threads} commit_ms={create_ms}",
    );

    // Log session I/O metadata
    for input in session.inputs() {
        log::warn!(
            "ort_session[{:?}]:   input name='{}' dtype={:?}",
            role,
            input.name(),
            input.dtype()
        );
    }
    for output in session.outputs() {
        log::warn!(
            "ort_session[{:?}]:   output name='{}' dtype={:?}",
            role,
            output.name(),
            output.dtype()
        );
    }

    // ── Smoke test: verify WebGPU can actually run inference ──────────
    // On some platforms (WSL2 with Lavapipe, headless systems, etc.)
    // the WebGPU EP registers successfully (Dawn finds a Vulkan device)
    // but compute shader execution fails at runtime.  Running a tiny
    // inference now catches this early and lets us fall back to CPU
    // instead of silently returning a broken session.
    match smoke_test_gpu_session(session, role, ep_name, None) {
        Ok(s) => session = s,
        Err(e) => {
            log::error!("ort_session[{role:?}]: {ep_name} smoke test failed, discarding session and falling back to CPU: {e}");
            return Err(e);
        }
    }

    Ok(session)
}

/// Build a DirectML session with optional strict mode (no CPU fallback).
#[cfg(target_os = "windows")]
fn build_dml_session_inner(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    strict: bool,
    device: Option<i32>,
) -> Result<(Session, String), String> {
    // Creation (including builder configuration) runs in a helper thread with a timeout: ORT's
    // `commit_from_file` has no timeout API and `SessionBuilder` is not Send, so configuration
    // must be in the same thread. Without the timeout a hung commit would hold the global
    // single-flight lock forever.
    let timeout = dml_creation_timeout();
    let path = onnx_path.to_path_buf();
    let choice_owned = choice.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ort-dml-commit".to_string())
        .spawn(move || {
            let _ = tx.send(create_dml_session(
                &path,
                role,
                &choice_owned,
                strict,
                device,
            ));
        })
        .map_err(|e| format!("spawn DirectML session creation thread failed: {e}"))?;

    let (mut session, selected, threads, create_ms) = match rx.recv_timeout(timeout) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            // Creation timeout (strict and fallback alike): strict is expected to "fail fast" on
            // this model, so a timeout means a driver hang, not a capability issue; disable
            // DirectML so the fallback finishes on CPU, bounding the worst case to one ~10 s.
            disable_directml(
                device,
                &format!("DirectML session creation exceeded {timeout:?} (commit hung)"),
            );
            return Err(format!(
                "DirectML session creation timed out after {timeout:?} (ORT commit hung); falling back"
            ));
        }
    };

    // ── Detailed diagnostic logging ────────────────────────────────────
    log::warn!(
        "ort_session[{role:?}]: created session ep={selected} strict={strict} intra_threads={threads} commit_ms={create_ms}",
    );
    // Log session I/O metadata (names, shapes, types)
    for input in session.inputs() {
        log::warn!(
            "ort_session[{:?}]:   input name='{}' dtype={:?}",
            role,
            input.name(),
            input.dtype()
        );
    }
    for output in session.outputs() {
        log::warn!(
            "ort_session[{:?}]:   output name='{}' dtype={:?}",
            role,
            output.name(),
            output.dtype()
        );
    }

    // The GAME estimator graph has DirectML/CPU boundaries and depends on joint boundaries/maskN
    // semantics: a synthetic all-true pre-check triggers an access violation in ORT's native
    // layer, while real inputs partition fine. Same as HachiTune's DirectML path: register the
    // provider and use real model inputs, with no synthetic smoke test for such multi-graph models.
    if role == OrtSessionRole::Game {
        log::warn!(
            "ort_session[{role:?}]: skipping synthetic DirectML smoke test; validation uses the GAME graph's real inputs"
        );
        return Ok((session, selected.to_string()));
    }

    match smoke_test_gpu_session(session, role, "DirectML", device) {
        Ok(s) => session = s,
        Err(e) => {
            log::error!("ort_session[{role:?}]: DirectML smoke test failed, discarding session and falling back to CPU: {e}");
            return Err(e);
        }
    }

    Ok((session, selected.to_string()))
}

/// Configures and creates a DirectML session inside the helper thread (`SessionBuilder` is not
/// Send); called from [`build_dml_session_inner`] so a creation timeout can be applied.
#[cfg(target_os = "windows")]
fn create_dml_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    strict: bool,
    device: Option<i32>,
) -> Result<(Session, &'static str, usize, u128), String> {
    let builder =
        Session::builder().map_err(|e| format!("create ort session builder failed: {e}"))?;

    let (builder, selected) = try_register_directml_ep(builder, role, device)?;

    let device_desc = describe_dml_device(device);
    log::warn!(
        "ort_session[{role:?}]: model={} ep={selected} device={device_desc} strict={strict} (choice={choice}, global_env={})",
        onnx_path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
        env_ep_choice(),
    );

    // GAME is a chain of five independent graphs with dynamic axes and CPU/DirectML partition
    // boundaries: keep ORT's normal graph optimization and memory pattern (as HachiTune does),
    // no device-allocated initializers.
    if role == OrtSessionRole::Game {
        let cores = host_threads(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .max(2),
        );
        let mut builder = builder
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| format!("set GAME graph optimization level failed: {e}"))?
            .with_memory_pattern(true)
            .map_err(|e| format!("enable GAME memory pattern failed: {e}"))?
            .with_parallel_execution(true)
            .map_err(|e| format!("enable GAME parallel execution failed: {e}"))?
            .with_inter_threads(2)
            .map_err(|e| format!("set GAME inter-op threads failed: {e}"))?
            .with_intra_threads(cores)
            .map_err(|e| format!("set GAME intra-op threads failed: {e}"))?;
        let t_create = std::time::Instant::now();
        let session = builder
            .commit_from_file(onnx_path)
            .map_err(|e| format!("load GAME ONNX into DirectML session failed: {e}"))?;
        return Ok((session, selected, cores, t_create.elapsed().as_millis()));
    }

    // ── DirectML-specific config ────────────────────────────────────────
    let builder = builder
        .with_optimization_level(GraphOptimizationLevel::Disable)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        .with_memory_pattern(false)
        .map_err(|e| format!("set memory pattern failed: {e}"))?
        .with_device_allocated_initializers()
        .map_err(|e| format!("enable device allocated initializers failed: {e}"))?
        .with_flush_to_zero()
        .map_err(|e| format!("enable flush-to-zero failed: {e}"))?
        .with_prepacking(false)
        .map_err(|e| format!("disable prepacking failed: {e}"))?
        // Override dynamic dimensions to fixed values: DirectML performs best when shapes are
        // known at creation time (dynamic dimensions force generic kernels).
        //
        // Vocoder only: these overrides depend on the model's exported dimension names
        // (`batch` by name, `time` by denotation). NSF-HiFiGAN / FCPE use `batch` / `time`, while
        // the HNSEP mask-only model uses `batch_size` / `n_frames` (verified), so they would be
        // no-ops there; and if HNSEP's axis were ever renamed to `time`, 4096 would silently
        // mismatch its `n_frames % 32 == 0` requirement. So gate explicitly by role: only
        // vocoder / pitch detection pin `time`.
        .with_dimension_override("batch", 1)
        .map_err(|e| format!("override batch dim failed: {e}"))?;

    // `time` is pinned per role separately (`builder` is an immutable binding here, so a mutable
    // rebinding adds this conditional builder step).
    let mut builder = builder;
    if matches!(
        role,
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector
    ) {
        builder = builder
            .with_dimension_override_by_denotation("time", 4096)
            .map_err(|e| format!("override time dim failed: {e}"))?;
    }

    if strict {
        // Disable CPU fallback: if any op cannot run on DirectML, creation fails; on success the
        // whole graph runs on GPU with zero partition boundaries (key for Pascal GPUs).
        builder = builder
            .with_disable_cpu_fallback()
            .map_err(|e| format!("disable cpu fallback failed: {e}"))?;
    } else {
        builder = builder
            .with_parallel_execution(true)
            .map_err(|e| format!("enable parallel execution failed: {e}"))?
            .with_inter_threads(2)
            .map_err(|e| format!("set inter threads failed: {e}"))?;
    }

    // ── Thread config ───────────────────────────────────────────────────
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);
    let threads = host_threads(if strict {
        // Strict mode: ALL ops on GPU. CPU threads are irrelevant —
        // keep 2 to avoid overhead.
        2
    } else {
        // Fallback mode: CPU handles unsupported ops.
        // Max threads for fastest CPU fallback throughput.
        cores.max(4)
    });

    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let session = builder
        .commit_from_file(onnx_path)
        .map_err(|e| format!("load onnx into ort session failed: {e}"))?;
    let create_ms = t_create.elapsed().as_millis();

    Ok((session, selected, threads, create_ms))
}

/// CPU thread budget cap during diagnostics (0 = unlimited). Benchmarks and prewarm run real
/// inference; a render-level budget (`cores/2`, 8 to 16 threads) would starve the real-time audio
/// thread. A process-level static because the value is read deep inside four builders
/// (`cpu_intra_threads`) and only set during `DiagnosticBudget`'s lifetime, when no new render
/// sessions are built.
static DIAGNOSTIC_THREAD_CAP: AtomicUsize = AtomicUsize::new(0);

/// Depth of concurrent budget scopes: `enter` adds one, `Drop` subtracts one.
static DIAGNOSTIC_BUDGET_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// Thread budget lease during diagnostics: entering clamps the cap to `threads`, the last one to
/// leave clears it. Not "restore the old value on leave": startup prewarm threads of three models
/// overlap, and a restore-on-drop would leave the cap stuck at 2 (slowing every later session
/// rebuild 3-4x on multi-core machines; review round 5, P2-1). Count + last-one-out is safe.
pub struct DiagnosticBudget {
    _private: (),
}

impl DiagnosticBudget {
    /// Enters the diagnostic budget; `threads = 2` is recommended. With overlapping scopes the
    /// latest value wins (all current call sites use 2).
    pub fn enter(threads: usize) -> Self {
        DIAGNOSTIC_BUDGET_DEPTH.fetch_add(1, Ordering::AcqRel);
        DIAGNOSTIC_THREAD_CAP.store(threads.max(1), Ordering::Release);
        Self { _private: () }
    }
}

impl Drop for DiagnosticBudget {
    fn drop(&mut self) {
        if DIAGNOSTIC_BUDGET_DEPTH.fetch_sub(1, Ordering::AcqRel) == 1 {
            DIAGNOSTIC_THREAD_CAP.store(0, Ordering::Release);
        }
    }
}

/// Applies the diagnostic cap to the base budget (pure, unit-testable).
fn apply_diagnostic_cap(base: usize, cap: usize) -> usize {
    if cap == 0 {
        base
    } else {
        base.min(cap).max(1)
    }
}

static HOST_THREAD_BUDGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub fn set_host_thread_budget(threads: usize) {
    HOST_THREAD_BUDGET.store(threads, std::sync::atomic::Ordering::Release);
}
fn host_threads(threads: usize) -> usize {
    let cap = HOST_THREAD_BUDGET.load(std::sync::atomic::Ordering::Acquire);
    if cap == 0 || threads == 0 {
        threads
    } else {
        threads.min(cap.max(1))
    }
}

// Standalone defaults retain the platform policy; hosted sessions apply a cap.
fn cpu_intra_threads(role: OrtSessionRole) -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);
    let base = match role {
        OrtSessionRole::Separator => cores,
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector | OrtSessionRole::Game => {
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                cores
            } else {
                (cores / 2).max(2)
            }
        }
    };
    host_threads(apply_diagnostic_cap(
        base,
        DIAGNOSTIC_THREAD_CAP.load(Ordering::Acquire),
    ))
}

/// Whole-clip HNSEP sizes vary with the material length, so the CPU arena/pattern would retain
/// huge intermediate blocks. Other models keep the reuse policy; ort-tract on Intel macOS does
/// not touch native-ORT-only configuration.
fn cpu_memory_reuse(role: OrtSessionRole) -> bool {
    !matches!(role, OrtSessionRole::Separator)
        || cfg!(all(target_os = "macos", target_arch = "x86_64"))
}

/// Build a pure CPU session (used for "cpu" choice or fallback).
fn build_cpu_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
) -> Result<(Session, String), String> {
    build_cpu_session_with_memory_reuse(onnx_path, role, choice, cpu_memory_reuse(role))
}

/// Fixes graph optimization / threads / model and separates the allocation policy for short-input
/// oracle comparison; production entries choose by role.
fn build_cpu_session_with_memory_reuse(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    memory_reuse: bool,
) -> Result<(Session, String), String> {
    let mut builder =
        Session::builder().map_err(|e| format!("create ort session builder failed: {e}"))?;

    log::warn!(
        "ort_session[{role:?}]: model={} ep=cpu (choice={choice}, global_env={})",
        onnx_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        env_ep_choice(),
    );

    builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        .with_memory_pattern(memory_reuse)
        .map_err(|e| format!("set memory pattern failed: {e}"))?;

    if !memory_reuse {
        // Per ort-rc.13 ep/cpu.rs: only an explicit CPU(false) registration calls
        // DisableCpuMemArena; the default CPU keeps the arena, and turning off memory_pattern alone
        // does not release that large cache.
        builder = builder
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| format!("disable separator CPU arena failed: {e}"))?;
    }
    if matches!(role, OrtSessionRole::Separator) {
        // Enabled by explicit diagnostics only; the app / plugin do not produce ORT op logs, the
        // path comes from an isolated probe.
        if let Some(prefix) = std::env::var_os("HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX") {
            builder = builder
                .with_profiling(std::path::PathBuf::from(prefix))
                .map_err(|error| format!("enable separator operator profile failed: {error}"))?;
        }
    }

    let threads = cpu_intra_threads(role);
    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let session = builder
        .commit_from_file(onnx_path)
        .map_err(|e| format!("load onnx into ort session failed: {e}"))?;
    let create_ms = t_create.elapsed().as_millis();

    log::warn!(
        "ort_session[{role:?}]: created session ep=cpu intra_threads={threads} commit_ms={create_ms}",
    );

    Ok((session, "cpu".to_string()))
}

// ─── GPU Diagnostic & Provider Enumeration ────────────────────────────────

/// Diagnostic info about GPU setup for user-facing reporting.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuDiagnostic {
    /// List of all ONNX Runtime execution provider names available in the DLL.
    pub available_providers: Vec<String>,
    /// The EP that was actually selected (e.g. "webgpu", "directml", "cpu").
    pub selected_ep: String,
    /// GPU device ID that was requested (from env or default 0).
    pub gpu_device_id: i32,
    /// The ONNX Runtime build info string.
    pub ort_build_info: String,
}

/// Enumerates available ONNX Runtime execution providers by querying ORT. NOTE: WebGPU is only
/// probed on Linux x86_64 and macOS ARM64 (Vulkan/Metal are safe); on Windows probing can crash
/// natively, so WebGPU there is only used when explicitly selected.
pub fn diagnose_available_providers() -> Vec<String> {
    ensure_ort_backend();
    let mut providers = vec!["CPUExecutionProvider".to_string()];

    // WebGPU — compiled on Linux x86_64 / macOS ARM64 only.
    // Excluded: Windows (Dawn/D3D12 crash risk), Linux ARM64 (no prebuilt binary),
    //           WSL2 (Vulkan not available; Dawn init hangs at shutdown).
    // Three wordings because "not compiled in", "compiled but skipped" and "compiled but probe
    // failed" need different next steps. Only the log distinguishes them; `available_providers`
    // stays unchanged (it is read by the UI and diagnostic bundles).
    #[cfg(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    {
        if cpu_only_mode() {
            // Merely registering the WebGPU EP starts Dawn/Tint and its
            // shader-compiler threads.  On a headless runner that corrupts
            // the heap, so a CPU-only pin must not even *enumerate* GPUs.
            log::warn!("[ort] webgpu: skipped(HIFISHIFTER_ORT_EP=cpu)");
        } else if cfg!(target_os = "linux") && is_wsl2() {
            log::warn!(
                "[ort] webgpu: skipped(wsl2) — dawn needs a real vulkan device, \
                 WSL2 only exposes the d3d12 passthrough"
            );
        } else if probe_webgpu_ep_available() {
            log::warn!("[ort] webgpu: available");
            providers.push("WebGpuExecutionProvider".to_string());
        } else {
            log::warn!("[ort] webgpu: probe-failed(dawn could not register this ep)");
        }
    }

    // CoreML -- macOS ARM64 only (Apple Neural Engine / GPU).
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if !cpu_only_mode() && probe_coreml_ep_available() {
        providers.push("CoreMLExecutionProvider".to_string());
    }

    // DirectML — Windows only
    if !cpu_only_mode() && probe_directml_ep_available() {
        providers.push("DmlExecutionProvider".to_string());
    }

    providers
}

/// Quick check: registers the WebGPU EP on a temporary builder (true if available). Wrapped in
/// catch_unwind because Dawn can crash; compiled on Linux/macOS ARM only.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn probe_webgpu_ep_available() -> bool {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match Session::builder() {
            Ok(builder) => {
                let wgpu = if cfg!(target_os = "linux") {
                    ort::ep::WebGPU::default()
                        .with_dawn_backend_type(ort::ep::webgpu::DawnBackendType::Vulkan)
                        .build()
                } else {
                    ort::ep::WebGPU::default().build()
                };
                match builder.with_execution_providers([wgpu]) {
                    Ok(_) => true,
                    Err(e) => {
                        log::debug!("ort_session: probe_webgpu_ep — NOT available: {e}");
                        false
                    }
                }
            }
            Err(e) => {
                log::error!("ort_session: probe_webgpu_ep — session builder failed: {e}");
                false
            }
        }));

    match result {
        Ok(available) => available,
        Err(panic) => {
            let msg = panic.downcast_ref::<&str>().copied().unwrap_or("unknown");
            log::error!("ort_session: probe_webgpu_ep — PANICKED: {msg}");
            log_vulkan_diagnostics();
            false
        }
    }
}

/// Quick check: try registering the CoreML EP on a temporary session builder.
/// Returns true if CoreML EP is available in the loaded ORT binary.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn probe_coreml_ep_available() -> bool {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match Session::builder() {
            Ok(builder) => {
                let ep = build_coreml_ep(OrtSessionRole::Vocoder).build();
                match builder.with_execution_providers([ep]) {
                    Ok(_) => true,
                    Err(e) => {
                        log::debug!("ort_session: probe_coreml_ep - NOT available: {e}");
                        false
                    }
                }
            }
            Err(e) => {
                log::error!("ort_session: probe_coreml_ep - session builder failed: {e}");
                false
            }
        }));

    match result {
        Ok(available) => available,
        Err(panic) => {
            let msg = panic.downcast_ref::<&str>().copied().unwrap_or("unknown");
            log::error!("ort_session: probe_coreml_ep - PANICKED: {msg}");
            false
        }
    }
}

/// Quick check: try registering DirectML EP on a temporary session builder.
/// Returns true if DirectML EP is available in the loaded ORT binary.
#[cfg(target_os = "windows")]
fn probe_directml_ep_available() -> bool {
    match Session::builder() {
        Ok(builder) => {
            let ep = ort::ep::DirectML::default().build();
            builder.with_execution_providers([ep]).is_ok()
        }
        Err(_) => false,
    }
}

/// Stub: DirectML EP not compiled in.
#[cfg(not(target_os = "windows"))]
const fn probe_directml_ep_available() -> bool {
    false
}

/// Full GPU diagnostic: providers, device info.
///
/// Does NOT include a smoke test (that requires a model, handled by nsf_hifigan_onnx).
///
/// Both fields must be the values actually in effect, not defaults (`selected_ep` used to read
/// only the environment and `gpu_device_id` was hard-coded to `0`, which contradicted the session
/// really built on device 1).
pub fn diagnose_gpu() -> GpuDiagnostic {
    ensure_ort_backend();
    let available_providers = diagnose_available_providers();
    let selected_ep = ep_choice_for_role(OrtSessionRole::Vocoder);
    let gpu_device_id = effective_dml_device_id().unwrap_or(0);
    let ort_build_info = std::panic::catch_unwind(|| ort::info().to_string())
        .unwrap_or_else(|_| "ort::info() unavailable".to_string());

    GpuDiagnostic {
        available_providers,
        selected_ep,
        gpu_device_id,
        ort_build_info,
    }
}

#[cfg(test)]
mod tests;
