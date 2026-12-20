use hifishifter_kernel::sync::MutexExt;
use hifishifter_kernel::{
    fade_curves, gain, pitch_analysis, pitch_editing, renderer, synth_clip_cache, time_stretch,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hifishifter_kernel::byte_budget_cache::ByteBudgetCache;

use crate::state::TimelineState;
use hifishifter_kernel::rt_retirement::RetirementKeeper;
use time_stretch::time_stretch_interleaved;

/// Maximum stretch cache entries to prevent unbounded RAM growth.
const MAX_STRETCH_CACHE_ENTRIES: usize = 128;

/// How long the bus may stall before the instantaneous level falls back to zero. While playing
/// the bus generation advances every ~10-20 ms block; this threshold is far above the block
/// period and far below perception (see the meter thread comment).
const METER_STALL_FALLBACK: Duration = Duration::from_millis(150);

/// Meter bus slot count = the track limit the meter covers (see TrackMeterBus), 4 bytes per
/// slot; the meter thread warns once on overflow.
const METER_BUS_CAPACITY: usize = 512;

/// Panic isolation for the engine worker's command handlers: a worker panic would kill the
/// thread and silently disable the transport, so the panic is caught and the thread kept (same
/// discipline as the audio callback and `common::guard_command`). `AssertUnwindSafe` accepts
/// possibly inconsistent state, a clear net win over a dead thread. See the design notes.
fn contain_command_panic<F: FnOnce()>(what: &'static str, run: F) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err() {
        log::error!(
            "AudioEngine: command handler for {what} panicked; worker survived, this command was dropped"
        );
    }
}

/// Like [`contain_command_panic`], but the handler has its own `Result`: a panic maps to `Err`
/// so the caller's retry path takes over (a failed device switch schedules a backoff retry).
fn contain_command_panic_result<T, F>(what: &'static str, run: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String>,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(_) => {
            log::error!(
                "AudioEngine: command handler for {what} panicked; worker survived, treated as a handler failure"
            );
            Err(format!("{what} handler panicked"))
        }
    }
}

use super::device_watch::{
    output_device_changed, spawn_default_output_watcher, OutputDeviceIdentity,
};
use super::metronome;
use super::mix::TrackMeterBus;
use super::output_stream::{build_output_stream, OutputStreamArgs};
use super::resource_manager::ResourceManager;
use super::snapshot::{
    build_snapshot, build_snapshot_for_file, schedule_stretch_jobs, source_bounds_frames,
};
use super::types::{
    AudioEngineStateSnapshot, EngineCommand, EngineSnapshot, LiveCurve, LiveFade, LiveGainFrame,
    ResampledStereo, StretchJob, StretchKey, TrackMeterValue,
};
use hifishifter_kernel::engine_command::{GainPreviewTarget, VolumeCurveWindow};
use pitch_analysis::clip_jobs::schedule_clip_pitch_jobs;

use tauri::{Emitter, Manager};

// The debug_eprintln! macro is defined at the crate root (lib.rs), usable on hot paths crate-wide.

/// Event payload pushing stretch progress to the frontend.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StretchProgressPayload {
    /// Whether a stretch is running
    pub active: bool,
    /// Name of the clip being stretched
    pub clip_name: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMeterEntryPayload {
    pub track_id: String,
    pub peak_linear: f32,
    pub max_peak_linear: f32,
    pub clipped: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMeterPayload {
    pub tracks: Vec<TrackMeterEntryPayload>,
}

/// Event payload pushed to the frontend when pitch detection finishes.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClipPitchDataPayload {
    /// Unique clip ID
    pub clip_id: String,
    /// Absolute timeline time (s) of MIDI curve frame 0
    pub curve_start_sec: f64,
    /// MIDI pitch curve (one MIDI value per frame, 0 = silent)
    pub midi_curve: Vec<f32>,
    /// Frame period (ms), used by the frontend to convert frame indices to time
    pub frame_period_ms: f64,
    /// Source range this curve describes (the frontend checks it matches the current window).
    pub source_window_sec: [f64; 2],
}

pub struct AudioEngine {
    tx: mpsc::Sender<EngineCommand>,

    snapshot: Arc<ArcSwap<EngineSnapshot>>,
    /// Transient gain-drag preview frame (lock-free read; the worker writes). Swapped by Arc;
    /// the audio callback checks it belongs to the current snapshot via Arc::ptr_eq.
    live_gain: Arc<ArcSwap<LiveGainFrame>>,

    is_playing: Arc<AtomicBool>,
    /// "Transport waits in place for render" flag (set dynamically by the RT callback): playing
    /// state kept, position frozen, silent output until the Clips covering the unrendered window
    /// are ready, then playback continues. Cleared by a ready block / stop / pause.
    play_start_wait: Arc<AtomicBool>,
    target: Arc<Mutex<Option<String>>>,
    base_frames: Arc<AtomicU64>,
    position_frames: Arc<AtomicU64>,
    duration_frames: Arc<AtomicU64>,
    sample_rate: Arc<AtomicU32>,
    /// The worker has initialized sample_rate to the real output device value. The initial
    /// AtomicU32 is 44100, so a real 44100 device cannot be detected by "value changed".
    worker_ready: Arc<AtomicBool>,
    /// Shutdown flag shared with the meter thread.
    meter_shutdown: Arc<AtomicBool>,
    /// Shutdown flag for the default-output watcher.
    device_watch_shutdown: Arc<AtomicBool>,
    /// Gate so `send` warns about a SendError only once (shared across Clones; after the worker
    /// is gone every command fails, so the gate avoids flooding the log).
    send_failed_logged: Arc<AtomicBool>,
}

impl Clone for AudioEngine {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            snapshot: self.snapshot.clone(),
            live_gain: self.live_gain.clone(),
            is_playing: self.is_playing.clone(),
            play_start_wait: self.play_start_wait.clone(),
            target: self.target.clone(),
            base_frames: self.base_frames.clone(),
            position_frames: self.position_frames.clone(),
            duration_frames: self.duration_frames.clone(),
            sample_rate: self.sample_rate.clone(),
            worker_ready: self.worker_ready.clone(),
            meter_shutdown: self.meter_shutdown.clone(),
            device_watch_shutdown: self.device_watch_shutdown.clone(),
            send_failed_logged: self.send_failed_logged.clone(),
        }
    }
}

impl AudioEngine {
    pub fn new() -> Self {
        Self::with_app_handle(None)
    }

    /// Posts one engine command to the worker. The kernel-side host callback
    /// (`app_events::AppHostCallbacks`) cannot reach the private channel, so it comes through
    /// here; the app handle no longer travels over the (pure-data) command channel. A SendError
    /// means the worker is gone (after a normal Shutdown, or died): only the first one is
    /// logged, as the sole evidence of "transport silently dead". See the design notes.
    pub fn send(&self, command: EngineCommand) {
        self.dispatch(command);
    }

    /// Shared posting path of all command entries: `send` and the public methods
    /// (`play_original` / `stop` / `update_timeline` ...) follow the same warning discipline.
    fn dispatch(&self, command: EngineCommand) {
        if self.tx.send(command).is_err()
            && !self.device_watch_shutdown.load(Ordering::Relaxed)
            && !self.send_failed_logged.swap(true, Ordering::AcqRel)
        {
            log::error!(
                "AudioEngine: worker is gone without shutdown; this and later commands are dropped"
            );
        }
    }

    fn with_app_handle(app_handle: Option<tauri::AppHandle>) -> Self {
        let (tx, rx) = mpsc::channel::<EngineCommand>();
        let tx_for_worker = tx.clone();

        let is_playing = Arc::new(AtomicBool::new(false));
        let play_start_wait = Arc::new(AtomicBool::new(false));
        let target = Arc::new(Mutex::new(None));
        let base_frames = Arc::new(AtomicU64::new(0));
        let position_frames = Arc::new(AtomicU64::new(0));
        let duration_frames = Arc::new(AtomicU64::new(0));
        let sample_rate = Arc::new(AtomicU32::new(44100));
        let worker_ready = Arc::new(AtomicBool::new(false));

        // Shared snapshot store for both the audio callback and command-side status queries.
        // This is updated by the engine worker thread.
        let snapshot: Arc<ArcSwap<EngineSnapshot>> =
            Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(44100)));
        let live_gain: Arc<ArcSwap<LiveGainFrame>> = Arc::new(ArcSwap::from_pointee(
            LiveGainFrame::empty(Arc::new(EngineSnapshot::empty(44100))),
        ));
        let meter_state = Arc::new(Mutex::new(HashMap::<String, TrackMeterValue>::new()));
        let meter_generation = Arc::new(AtomicU64::new(0));
        let meter_app_handle = Arc::new(Mutex::new(app_handle.clone()));
        let meter_shutdown = Arc::new(AtomicBool::new(false));
        let meter_shutdown_for_thread = meter_shutdown.clone();
        let device_watch_shutdown = Arc::new(AtomicBool::new(false));
        // Lock-free per-track peak handoff between the audio callback and the
        // meter thread (see mix::TrackMeterBus). The slot count is the track limit of the meter:
        // tracks beyond it mix and play normally but the meter stays 0 (silent failure), hence the
        // generous capacity (512 slots = 2 KB) and a one-shot warning (see meter loop).
        let meter_bus = Arc::new(TrackMeterBus::with_capacity(METER_BUS_CAPACITY));
        let meter_bus_for_meter = meter_bus.clone();

        // Metronome: the command thread writes config / click table; the callback reads lock-free.
        let metro = Arc::new(metronome::MetronomeRt::new());
        let metro_for_worker = metro.clone();
        let metro_for_cb = metro.clone();

        let metro_for_thread = metro_for_worker;
        let is_playing_thread = is_playing.clone();
        let play_start_wait_thread = play_start_wait.clone();
        let target_thread = target.clone();
        let base_frames_thread = base_frames.clone();
        let position_frames_thread = position_frames.clone();
        let duration_frames_thread = duration_frames.clone();
        let sample_rate_thread = sample_rate.clone();
        let worker_ready_thread = worker_ready.clone();

        let snapshot_for_thread = snapshot.clone();
        let live_gain_for_thread = live_gain.clone();
        {
            let meter_state = meter_state.clone();
            let meter_generation = meter_generation.clone();
            let meter_app_handle = meter_app_handle.clone();
            let meter_shutdown = meter_shutdown_for_thread.clone();
            let snapshot_for_meter = snapshot_for_thread.clone();
            let meter_bus = meter_bus_for_meter.clone();
            // Atomics for the transport heartbeat (read-only observation, so logs can verify
            // whether playback advances and whether it repeatedly enters the wait).
            let hb_is_playing = is_playing_thread.clone();
            let hb_position = position_frames_thread.clone();
            let hb_waiting = play_start_wait_thread.clone();
            let hb_sample_rate = sample_rate_thread.clone();
            thread::spawn(move || {
                // stderr logging, map rebuilds and event emission all live on
                // this thread so the audio callback stays lock-free.
                //
                // This thread **only observes** (logging / meter publishing): releasing the wait is
                // driven by the render thread's `RenderedClipsChanged`.
                let debug_pending = hifishifter_kernel::log_policy::probes_enabled();
                let mut last_bus_generation = u64::MAX;
                let mut last_map_generation = u64::MAX;
                let mut last_pending_log_sec = u64::MAX;
                // Last logged wait position (dedups the wait log: the callback reports every block;
                // one log per position, re-logged on a position change / new wait).
                let mut last_wait_log_pos = u64::MAX;
                // Transport heartbeat timer (see heartbeat below).
                let mut last_transport_heartbeat = Instant::now();
                // Last time the bus advanced (every block while playing).
                let mut last_bus_advance = Instant::now();
                // One-shot overflow warning flag (private to the meter thread).
                let meter_over_capacity_warned = AtomicBool::new(false);
                loop {
                    if meter_shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(33));

                    // Drain RT-side reports and log them here, not in the callback.
                    // Diagnostics only: the waiting callback reports its frozen position per block.
                    let transport_wait_pos = meter_bus.take_transport_wait_pos();
                    if transport_wait_pos > 0 && transport_wait_pos != last_wait_log_pos {
                        log::warn!(
                            "[mix] transport waiting for render at pos={} — frozen until the covering clips are ready",
                            transport_wait_pos
                        );
                    }
                    last_wait_log_pos = transport_wait_pos;

                    // -- transport heartbeat (every 5 s, only while playing / waiting) --
                    // The reliable observation for "audio plays but the cursor is stuck": shows
                    // whether playback advances and whether it repeatedly waits in place.
                    if last_transport_heartbeat.elapsed() >= Duration::from_secs(5) {
                        let playing = hb_is_playing.load(Ordering::Relaxed);
                        let waiting = hb_waiting.load(Ordering::Relaxed);
                        if playing || waiting {
                            let sr = hb_sample_rate.load(Ordering::Relaxed).max(1) as f64;
                            let pos = hb_position.load(Ordering::Relaxed) as f64 / sr;
                            log::warn!(
                                "[transport] heartbeat pos={:.2}s playing={} waiting={}",
                                pos,
                                playing,
                                waiting
                            );
                        }
                        last_transport_heartbeat = Instant::now();
                    }
                    let pending_pos = meter_bus.take_pending_pos();
                    if debug_pending && pending_pos > 0 {
                        let snap = snapshot_for_meter.load_full();
                        let sec = pending_pos / u64::from(snap.sample_rate.max(1));
                        if sec != last_pending_log_sec {
                            last_pending_log_sec = sec;
                            for clip in snap.clips.iter() {
                                if clip.needs_synthesis && clip.rendered_pcm.is_none() {
                                    let clip_end =
                                        clip.start_frame.saturating_add(clip.length_frames);
                                    if clip.start_frame < pending_pos && clip_end > pending_pos {
                                        log::warn!(
                                            "[mix] PENDING clip_id={} needs_synthesis=true rendered_pcm=None pos={}",
                                            clip.clip_id, pending_pos
                                        );
                                    }
                                }
                            }
                        }
                    }

                    // Audio-thread faults (panic / stream error) registered on the RT side become
                    // logs here; the callback only did one atomic write (see `mix::RtFault`).
                    if let Some(fault) = meter_bus.take_rt_fault() {
                        log::error!("{}", fault.log_message());
                    }

                    let bus_generation = meter_bus.generation();
                    let map_generation = meter_generation.load(Ordering::Relaxed);
                    let bus_advanced = bus_generation != last_bus_generation;
                    let map_changed = map_generation != last_map_generation;
                    if !bus_advanced && !map_changed {
                        // -- bus stall fallback (pause / stream stop) --
                        // The RT callback does not publish while paused, so the generation freezes
                        // and the meter could stick on the last peak. After METER_STALL_FALLBACK
                        // the instantaneous peak is zeroed and resent once; peak hold and the clip
                        // flag stay. Never fires during normal playback.
                        if last_bus_advance.elapsed() < METER_STALL_FALLBACK {
                            continue;
                        }
                        let mut state = meter_state.lock_or_recover();
                        let mut changed = false;
                        for value in state.values_mut() {
                            if value.peak_linear != 0.0 {
                                value.peak_linear = 0.0;
                                changed = true;
                            }
                        }
                        if !changed {
                            continue;
                        }
                    }

                    // Merge fresh RT peaks into the shared meter map. When only
                    // map_generation changed (worker reset/idle), re-emit as-is.
                    if bus_advanced {
                        last_bus_advance = Instant::now();
                        let snap = snapshot_for_meter.load_full();
                        // Track count exceeds the bus capacity: the meter silently fails for the
                        // overflow tracks (slot_peak returns 0); warn once.
                        if snap.track_ids.len() > METER_BUS_CAPACITY
                            && !meter_over_capacity_warned.swap(true, Ordering::Relaxed)
                        {
                            log::warn!(
                                "[engine] track count {} exceeds meter bus capacity {METER_BUS_CAPACITY}: meters dead beyond capacity (audio unaffected)",
                                snap.track_ids.len()
                            );
                        }
                        let mut state = meter_state.lock_or_recover();
                        let mut next: HashMap<String, TrackMeterValue> =
                            HashMap::with_capacity(snap.track_ids.len());
                        for (slot, track_id) in snap.track_ids.iter().enumerate() {
                            let block_peak = meter_bus.slot_peak(slot);
                            let prev = state.get(track_id).copied().unwrap_or_default();
                            next.insert(
                                track_id.clone(),
                                TrackMeterValue {
                                    peak_linear: block_peak,
                                    max_peak_linear: prev.max_peak_linear.max(block_peak),
                                    clipped: prev.clipped || block_peak >= 1.0,
                                },
                            );
                        }
                        *state = next;
                    }
                    last_bus_generation = bus_generation;
                    last_map_generation = map_generation;

                    let payload = {
                        let state = meter_state.lock_or_recover();
                        TrackMeterPayload {
                            tracks: state
                                .iter()
                                .map(|(track_id, value)| TrackMeterEntryPayload {
                                    track_id: track_id.clone(),
                                    peak_linear: value.peak_linear,
                                    max_peak_linear: value.max_peak_linear,
                                    clipped: value.clipped,
                                })
                                .collect(),
                        }
                    };

                    // Fetch the global handle lazily: the engine is created before Tauri setup
                    // registers the process-wide `app_events` handle (see the design notes).
                    let app = {
                        let mut guard = meter_app_handle.lock_or_recover();
                        if guard.is_none() {
                            *guard = crate::app_events::app_handle().cloned();
                        }
                        guard.clone()
                    };
                    let Some(app) = app else {
                        continue;
                    };
                    let _ = app.emit("track_meter", payload);
                }
            });
        }
        // The watcher's channel and shutdown flag are used in the worker thread.
        let tx_for_device_watch = tx.clone();
        let device_watch_shutdown_for_thread = device_watch_shutdown.clone();
        thread::spawn(move || {
            // Order matters: first wait for a stream that can really play, then start the watcher
            // from its identity. Letting the watcher guess a baseline first desynchronizes the two
            // baselines and a real switch is missed forever.
            let startup =
                match wait_for_output_stream(&rx, &worker_ready_thread, |device, config| {
                    let channels = config.channels() as usize;
                    let sample_format = config.sample_format();
                    let stream_config: cpal::StreamConfig = config.into();
                    build_output_stream(OutputStreamArgs {
                        device,
                        config: stream_config,
                        sample_format,
                        channels,
                        snapshot: snapshot_for_thread.clone(),
                        live_gain: live_gain_for_thread.clone(),
                        is_playing: is_playing_thread.clone(),
                        play_start_wait: play_start_wait_thread.clone(),
                        position_frames: position_frames_thread.clone(),
                        duration_frames: duration_frames_thread.clone(),
                        meter_bus: meter_bus.clone(),
                        metro: metro_for_cb.clone(),
                        tx: tx_for_worker.clone(),
                    })
                }) {
                    Some(value) => value,
                    None => return,
                };

            let mut stream = Some(startup.stream);
            let mut sr = startup.sample_rate;
            let mut current_output = Some(startup.identity.clone());
            // Commands buffered during the wait (in order) are handled first in the main loop.
            let mut pending_commands: VecDeque<EngineCommand> = startup.buffered;
            sample_rate_thread.store(sr, Ordering::Relaxed);
            worker_ready_thread.store(true, Ordering::Release);
            spawn_default_output_watcher(
                tx_for_device_watch.clone(),
                device_watch_shutdown_for_thread.clone(),
                Some(startup.identity),
            );

            // Re-initialize the shared snapshot to the actual output sample rate.
            //
            // Use `swap` to take back the old value instead of `store`: the audio callback may
            // already hold the old snapshot, and dropping it here would make the callback's later
            // release the last one, running the destructor on the RT thread (see
            // `crate::rt_retirement`). Retire keep = 8, see the design notes.
            let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(8);
            retired_snapshots.retire(snapshot_for_thread.swap(Arc::new(EngineSnapshot::empty(sr))));

            // Async resource manager for decoded/resampled PCM.
            let resources = ResourceManager::new(tx_for_worker.clone());
            let cache_for_cmd = resources.cache().clone();

            // Time-stretch cache: computed, pitch-preserving loop buffers.
            let stretch_cache: Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>> = Arc::new(
                Mutex::new(ByteBudgetCache::from_env(MAX_STRETCH_CACHE_ENTRIES)),
            );
            let stretch_cache_for_cmd = stretch_cache.clone();
            let stretch_cache_for_worker = stretch_cache.clone();

            let stretch_inflight: Arc<Mutex<HashSet<StretchKey>>> =
                Arc::new(Mutex::new(HashSet::new()));
            let stretch_inflight_for_cmd = stretch_inflight.clone();
            let stretch_inflight_for_worker = stretch_inflight.clone();

            let (stretch_tx, stretch_rx) = mpsc::channel::<StretchJob>();

            // Worker that computes SoundTouch stretch off the command thread.
            // Keep it small to avoid CPU spikes.
            {
                let cache = cache_for_cmd.clone();
                let stretch_cache = stretch_cache_for_worker.clone();
                let inflight = stretch_inflight_for_worker.clone();
                let tx_ready = tx_for_worker.clone();
                thread::spawn(move || {
                    while let Ok(job) = stretch_rx.recv() {
                        // Per-task panic isolation: after catch_unwind the inflight key is removed
                        // and the done event sent, so the clip can stretch again. The source path
                        // and key are taken outside the closure (its success path moves the key).
                        let inflight_key = job.key.clone();
                        let job_source_path = job.key.path.clone();
                        let job_result =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let runtime_available = match job.algorithm {
                                    time_stretch::StretchAlgorithm::SoundTouchDll => {
                                        hifishifter_kernel::soundtouch::is_available()
                                    }
                                    time_stretch::StretchAlgorithm::SignalsmithStretch
                                    | time_stretch::StretchAlgorithm::LinearResample => true,
                                    time_stretch::StretchAlgorithm::ElastiqueSoloist => false,
                                };
                                if !runtime_available {
                                    inflight.lock_or_recover().remove(&job.key);
                                    return;
                                }

                                let src = match super::io::get_resampled_stereo_cached(
                                    &job.key.path,
                                    job.key.out_rate,
                                    &cache,
                                ) {
                                    Some(v) => v,
                                    None => {
                                        inflight.lock_or_recover().remove(&job.key);
                                        return;
                                    }
                                };

                                let (src_start, src_end) = source_bounds_frames(
                                    job.source_start_sec,
                                    job.source_end_sec,
                                    src.frames,
                                    job.key.out_rate,
                                );
                                let loop_in_frames = src_end.saturating_sub(src_start) as usize;
                                if loop_in_frames < 2 {
                                    inflight.lock_or_recover().remove(&job.key);
                                    return;
                                }

                                let playback_rate =
                                    if job.playback_rate.is_finite() && job.playback_rate > 0.0 {
                                        job.playback_rate
                                    } else {
                                        1.0
                                    };
                                if (playback_rate - 1.0).abs() <= 1e-6 {
                                    inflight.lock_or_recover().remove(&job.key);
                                    return;
                                }

                                let i0 = (src_start as usize) * 2;
                                let i1 = (src_end as usize) * 2;
                                if i1 > src.pcm.len() || i0 + 4 > i1 {
                                    inflight.lock_or_recover().remove(&job.key);
                                    return;
                                }

                                let loop_pcm: Vec<f32> = src.pcm[i0..i1].to_vec();
                                let loop_out_frames =
                                    ((loop_in_frames as f64) / playback_rate).round().max(2.0)
                                        as usize;

                                // Push the stretch-start event to the frontend
                                if let Some(ref app) = job.app_handle {
                                    let _ = app.emit(
                                        "stretch_progress",
                                        StretchProgressPayload {
                                            active: true,
                                            clip_name: Some(job.clip_name.clone()),
                                        },
                                    );
                                }

                                let stretched = time_stretch_interleaved(
                                    &loop_pcm,
                                    2,
                                    job.key.out_rate,
                                    loop_out_frames,
                                    job.algorithm,
                                );

                                let stretched_src = ResampledStereo {
                                    sample_rate: job.key.out_rate,
                                    frames: loop_out_frames,
                                    pcm: Arc::new(stretched),
                                };

                                // Byte-budgeted LRU: evicts the least-recently-used
                                // entry beyond the entry cap or the byte budget.
                                let pcm_bytes = stretched_src.pcm_bytes();
                                stretch_cache.lock_or_recover().insert(
                                    job.key.clone(),
                                    stretched_src,
                                    pcm_bytes,
                                );

                                // Push the stretch-done event to the frontend
                                if let Some(ref app) = job.app_handle {
                                    let _ = app.emit(
                                        "stretch_progress",
                                        StretchProgressPayload {
                                            active: false,
                                            clip_name: None,
                                        },
                                    );
                                }

                                let _ = tx_ready.send(EngineCommand::StretchReady { key: job.key });
                            }));
                        if job_result.is_err() {
                            inflight.lock_or_recover().remove(&inflight_key);
                            if let Some(ref app) = job.app_handle {
                                let _ = app.emit(
                                    "stretch_progress",
                                    StretchProgressPayload {
                                        active: false,
                                        clip_name: None,
                                    },
                                );
                            }
                            log::error!(
                                "AudioEngine: stretch job for {} panicked; worker survived, clip can requeue",
                                job_source_path.display()
                            );
                        }
                    }
                });
            }

            let mut last_timeline: Option<Arc<TimelineState>> = None;
            let mut last_play_file: Option<(PathBuf, f64, String)> = None;
            let mut live_gain_targets: Option<GainPreviewState> = None;
            let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(8);
            let mut app_handle_for_worker: Option<tauri::AppHandle> = app_handle;
            // Commands pulled by try_recv while coalescing bursts: the render thread can push
            // RenderedClipsChanged per clip much faster than consumed, so other commands drained
            // must keep their order and be handled first next round (FIFO). Startup-buffered
            // commands are queued in front.
            let mut stashed_cmd: Option<EngineCommand> = None;
            // Retry time after a failed device rebuild (see `next_command`).
            let mut device_retry: Option<Instant> = None;
            let mut device_retry_backoff = Duration::from_millis(250);
            // Time of the latest **successful** forced rebuild (storm throttle criterion).
            let mut last_forced_rebuild_ok: Option<Instant> = None;

            loop {
                // The host handle is fetched **lazily**: the worker may start before Tauri setup
                // (`AudioEngine::new()` runs in `AppState::default()`), while the handle is the
                // process-wide sink registered to `app_events` at setup; the kernel command channel
                // is pure data and cannot carry an `AppHandle`.
                if app_handle_for_worker.is_none() {
                    app_handle_for_worker = crate::app_events::app_handle().cloned();
                }
                let cmd = match stashed_cmd.take() {
                    Some(cmd) => cmd,
                    None => match pending_commands.pop_front() {
                        Some(cmd) => cmd,
                        None => match next_command(&rx, &mut device_retry) {
                            Some(cmd) => cmd,
                            None => break,
                        },
                    },
                };
                // Coalesce bursts of RenderedClipsChanged: each is a full snapshot rebuild
                // (O(clips)) from the current last_timeline, naturally idempotent, so draining the
                // duplicates right behind it needs one rebuild; otherwise redundant rebuilds
                // delay user commands (stop/seek).
                if matches!(cmd, EngineCommand::RenderedClipsChanged) {
                    loop {
                        match rx.try_recv() {
                            Ok(EngineCommand::RenderedClipsChanged) => continue,
                            Ok(other) => {
                                stashed_cmd = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }
                // Shutdown exits here whether received directly or via the drain stash; the
                // Shutdown arm of the match below stays unreachable.
                if matches!(cmd, EngineCommand::Shutdown) {
                    break;
                }
                let mut state = EngineWorkerState {
                    sr,
                    is_playing: &is_playing_thread,
                    play_start_wait: &play_start_wait_thread,
                    target: &target_thread,
                    base_frames: &base_frames_thread,
                    position_frames: &position_frames_thread,
                    duration_frames: &duration_frames_thread,
                    snapshot: &snapshot_for_thread,
                    live_gain: &live_gain_for_thread,
                    live_gain_targets: &mut live_gain_targets,
                    retired_live_gains: &mut retired_live_gains,
                    cache: &cache_for_cmd,
                    stretch_cache: &stretch_cache_for_cmd,
                    stretch_inflight: &stretch_inflight_for_cmd,
                    stretch_tx: &stretch_tx,
                    resources: &resources,
                    tx: &tx_for_worker,
                    last_timeline: &mut last_timeline,
                    last_play_file: &mut last_play_file,
                    retired_snapshots: &mut retired_snapshots,
                    app_handle: app_handle_for_worker.clone(),
                    meter_state: &meter_state,
                    meter_generation: &meter_generation,
                };
                match cmd {
                    EngineCommand::SetMetronome { config } => {
                        metro_for_thread.store_config(&config);
                    }
                    EngineCommand::SetMetronomeSchedule { clicks } => {
                        metro_for_thread.store_schedule(clicks);
                    }
                    EngineCommand::EvictSourcePath { path } => {
                        contain_command_panic("EvictSourcePath", || {
                            handle_evict_source_path(&mut state, &path)
                        });
                    }
                    EngineCommand::Stop => {
                        contain_command_panic("Stop", || handle_stop(&mut state))
                    }
                    EngineCommand::SeekSec { sec } => {
                        contain_command_panic("SeekSec", || handle_seek_sec(&mut state, sec))
                    }
                    EngineCommand::PlayFrom { sec } => {
                        contain_command_panic("PlayFrom", || handle_play_from(&mut state, sec))
                    }
                    EngineCommand::DefaultOutputDeviceChanged { force } => {
                        // Storm throttle: a successful rebuild does not prove the fault is over;
                        // the backoff resets only after the last forced rebuild **survived
                        // STREAM_STORM_QUIET**. A force inside a storm is dropped if a retry is
                        // already scheduled, else scheduled at the current backoff.
                        if force
                            && last_forced_rebuild_ok
                                .is_some_and(|at| at.elapsed() < STREAM_STORM_QUIET)
                        {
                            if device_retry.is_none() {
                                device_retry = Some(Instant::now() + device_retry_backoff);
                                device_retry_backoff =
                                    (device_retry_backoff * 2).min(Duration::from_secs(2));
                                log::warn!(
                                    "AudioEngine: repeated stream fault; forced rebuild deferred by {:?}",
                                    device_retry_backoff
                                );
                            }
                            continue;
                        }
                        match contain_command_panic_result("DefaultOutputDeviceChanged", || {
                            handle_default_output_device_changed(
                                &mut state,
                                &mut stream,
                                &mut sr,
                                &mut current_output,
                                is_playing_thread.clone(),
                                play_start_wait_thread.clone(),
                                position_frames_thread.clone(),
                                duration_frames_thread.clone(),
                                sample_rate_thread.clone(),
                                meter_bus.clone(),
                                metro_for_thread.clone(),
                                &tx_for_worker,
                                force,
                            )
                        }) {
                            Ok(()) => {
                                // Success: back to the shortest retry interval.
                                device_retry = None;
                                device_retry_backoff = Duration::from_millis(250);
                                // The forced rebuild's success time is the storm criterion; a
                                // non-forced watcher switch leaves the storm state alone.
                                if force {
                                    last_forced_rebuild_ok = Some(Instant::now());
                                }
                            }
                            Err(error) => {
                                // A failure must be retryable: schedule a forced retry (exponential
                                // backoff capped at 2 s); commands are handled meanwhile.
                                log::warn!(
                                    "AudioEngine: output device switch failed: {error}; retrying in {:?}",
                                    device_retry_backoff
                                );
                                device_retry = Some(Instant::now() + device_retry_backoff);
                                device_retry_backoff =
                                    (device_retry_backoff * 2).min(Duration::from_secs(2));
                            }
                        }
                    }
                    EngineCommand::SetPlaying { playing, target } => {
                        handle_set_playing(&mut state, playing, target)
                    }
                    EngineCommand::UpdateTimeline(tl) => {
                        contain_command_panic("UpdateTimeline", || {
                            handle_update_timeline(&mut state, tl)
                        })
                    }
                    EngineCommand::SetGainPreview {
                        gesture_id,
                        seq,
                        targets,
                    } => contain_command_panic("SetGainPreview", || {
                        handle_set_gain_preview(&mut state, gesture_id, seq, targets)
                    }),
                    EngineCommand::ClearGainPreview { gesture_id } => {
                        contain_command_panic("ClearGainPreview", || {
                            handle_clear_gain_preview(&mut state, gesture_id)
                        })
                    }
                    EngineCommand::RenderedClipsChanged => {
                        contain_command_panic("RenderedClipsChanged", || {
                            handle_rendered_clips_changed(&mut state)
                        })
                    }
                    EngineCommand::StretchReady { key } => {
                        contain_command_panic("StretchReady", || {
                            handle_stretch_ready(&mut state, key)
                        })
                    }
                    EngineCommand::ClipPitchReady { clip_id } => {
                        contain_command_panic("ClipPitchReady", || {
                            handle_clip_pitch_ready(&mut state, clip_id)
                        })
                    }
                    // Background level analysis for dynamics (DYN): not gated by compose_enabled,
                    // driven by the parameter panel requesting dyn params (see commands::params).
                    EngineCommand::ScheduleDynLevelAnalysis => {
                        if let Some(tl) = state.last_timeline.clone() {
                            schedule_clip_pitch_jobs(&tl, state.tx, state.sr);
                        }
                    }
                    EngineCommand::SchedulePitchAnalysis => {
                        if let Some(tl) = state.last_timeline.clone() {
                            schedule_clip_pitch_jobs(&tl, state.tx, state.sr);
                        }
                    }
                    EngineCommand::AudioReady { key } => {
                        contain_command_panic("AudioReady", || handle_audio_ready(&mut state, key))
                    }
                    EngineCommand::PlayFile {
                        path,
                        offset_sec,
                        target,
                    } => contain_command_panic("PlayFile", || {
                        handle_play_file(&mut state, path, offset_sec, target)
                    }),
                    // Both entries (recv and drain stash) already break on Shutdown above; a future
                    // path missing the pre-filter degrades to a skip here, not an abort.
                    EngineCommand::Shutdown => {
                        log::error!(
                            "engine command loop received an unfiltered Shutdown; skipping it"
                        );
                    }
                }
            }
        });

        Self {
            tx,
            snapshot,
            live_gain,
            is_playing,
            play_start_wait,
            target,
            base_frames,
            position_frames,
            duration_frames,
            sample_rate,
            worker_ready,
            meter_shutdown,
            device_watch_shutdown,
            send_failed_logged: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed).max(1)
    }

    /// Updates the metronome config (on/off / volume / subdivision / accent / timbre).
    pub fn set_metronome(&self, config: metronome::MetronomeConfig) {
        self.dispatch(EngineCommand::SetMetronome { config });
    }

    /// Swaps in the metronome click table (ascending, output-device sample-rate domain).
    pub fn set_metronome_schedule(&self, clicks: Arc<Vec<metronome::MetronomeClick>>) {
        self.dispatch(EngineCommand::SetMetronomeSchedule { clicks });
    }

    pub fn shutdown(&self) {
        self.device_watch_shutdown.store(true, Ordering::Relaxed);
        self.meter_shutdown.store(true, Ordering::Relaxed);
        self.dispatch(EngineCommand::Shutdown);
    }

    /// Invalidates the decode and stretch caches of a source path. Called in `replace_clip_source`
    /// before `update_timeline`, so snapshot rebuilds never use the old file's data.
    pub fn evict_source_path(&self, path: &str) {
        self.dispatch(EngineCommand::EvictSourcePath {
            path: path.to_string(),
        });
    }

    pub fn update_timeline(&self, timeline: TimelineState) {
        self.dispatch(EngineCommand::UpdateTimeline(timeline));
    }

    /// Asks the worker to submit the missing per-clip pitch analysis jobs for the current timeline.
    /// Only for entries that must reschedule actively (MCP wait's trigger_analysis); normal edits
    /// already trigger scheduling through `update_timeline`.
    pub fn schedule_pitch_analysis(&self) {
        self.dispatch(EngineCommand::SchedulePitchAnalysis);
    }

    /// Transient gain-drag preview. Lightweight command: no timeline lock, no undo, no payload.
    pub fn set_gain_preview(&self, gesture_id: String, seq: u64, targets: Vec<GainPreviewTarget>) {
        self.dispatch(EngineCommand::SetGainPreview {
            gesture_id,
            seq,
            targets,
        });
    }

    /// Gesture end/cancel: clears only the same-named preview (a late clear spares a new gesture).
    pub fn clear_gain_preview(&self, gesture_id: String) {
        self.dispatch(EngineCommand::ClearGainPreview { gesture_id });
    }

    pub fn seek_sec(&self, sec: f64) {
        self.dispatch(EngineCommand::SeekSec { sec });
    }

    /// The engine's current **absolute** playback position (s): the single authority (the
    /// frontend's `playheadSec` is extrapolated from 30 Hz polling and lags the audible position),
    /// so `play_original` always reads this. Timeline playback's `base_frames` is always 0; file
    /// preview's `base_frames` is the offset, and their sum is the moment currently heard.
    pub fn position_sec(&self) -> f64 {
        let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
        let base = self.base_frames.load(Ordering::Relaxed);
        let pos = self.position_frames.load(Ordering::Relaxed);
        (base.saturating_add(pos)) as f64 / sr
    }

    /// Atomically starts timeline playback from absolute seconds, from the engine's **real
    /// position in command order**. position_sec() bypasses the command order (queued SeekSec /
    /// UpdateTimeline are invisible to it) and would override an in-flight seek; `PlayFrom { sec:
    /// None }` resolves the position after the worker applied all earlier commands (see
    /// `handle_play_from`). The caller must ensure the session target is the timeline.
    pub fn play_from_current(&self) {
        self.dispatch(EngineCommand::PlayFrom { sec: None });
    }

    #[allow(dead_code)]
    pub fn set_playing(&self, playing: bool, target: Option<&str>) {
        self.dispatch(EngineCommand::SetPlaying {
            playing,
            target: target.map(|s| s.to_string()),
        });
    }

    /// Engine-side single-file preview playback entry. `allow(dead_code)` stays: the whole
    /// `PlayFile` path (kernel command vocabulary variant, `handle_play_file`, dispatch arm) is
    /// kept and only this UI caller is missing; removing the entry alone would make the dispatch
    /// `match` non-exhaustive, and removing the variant is a kernel API change.
    #[allow(dead_code)]
    pub fn play_file(&self, path: &Path, offset_sec: f64, target: &str) {
        self.dispatch(EngineCommand::PlayFile {
            path: path.to_path_buf(),
            offset_sec,
            target: target.to_string(),
        });
    }

    pub fn stop(&self) {
        self.dispatch(EngineCommand::Stop);
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing.load(Ordering::Relaxed)
    }

    /// Returns true if the current snapshot contains clips that need synthesis
    /// but have no rendered PCM yet (i.e. a render is in progress or pending).
    pub fn snapshot_has_pending_clips(&self) -> bool {
        let snap = self.snapshot.load();
        snap.clips
            .iter()
            .any(|c| c.gain != 0.0 && c.needs_synthesis && c.rendered_pcm.is_none())
    }

    pub fn snapshot_state(&self) -> AudioEngineStateSnapshot {
        let sr = self.sample_rate.load(Ordering::Relaxed).max(1);
        let base = self.base_frames.load(Ordering::Relaxed);
        let pos = self.position_frames.load(Ordering::Relaxed);
        let dur = self.duration_frames.load(Ordering::Relaxed);
        AudioEngineStateSnapshot {
            is_playing: self.is_playing(),
            // Waiting in place for render: is_playing=true but the engine does not advance; the
            // frontend poll freezes the cursor and skips latency extrapolation.
            waiting_for_render: self.play_start_wait.load(Ordering::Relaxed),
            target: self.target.lock_or_recover().clone(),
            base_sec: base as f64 / sr as f64,
            position_sec: pos as f64 / sr as f64,
            duration_sec: dur as f64 / sr as f64,
        }
    }

    /// Called by the render thread after finishing a Clip (or hitting the cache and registering
    /// its key): tells the worker to swap in a snapshot with the latest render result. The only
    /// way "wait in place for render" is released, pushed by the **producer**.
    pub fn refresh_rendered_snapshot(&self) {
        self.dispatch(EngineCommand::RenderedClipsChanged);
    }
}

// --- Worker state structs ---

/// Product of a successful start: a playable stream, its sample rate / identity, and the
/// commands buffered while waiting.
struct StartupStream {
    stream: cpal::Stream,
    sample_rate: u32,
    identity: OutputDeviceIdentity,
    buffered: VecDeque<EngineCommand>,
}

/// How long a successful forced rebuild must survive before the fault counts as over (storm
/// throttle criterion). 5 s: in a driver renegotiation storm a bad stream errors again within
/// hundreds of ms, while in normal use a stream breaking within 5 s of a rebuild is almost
/// unknown; 5 s converges the storm rebuild rhythm to the ~2 s backoff chain.
const STREAM_STORM_QUIET: std::time::Duration = std::time::Duration::from_secs(5);

/// Takes the next command to handle; when a device-rebuild retry is due, **synthesizes** a
/// forced rebuild command. No sleep at the failure site: the worker is the only consumer of the
/// command channel, and blocking there would even miss the user's Stop. Waiting uses
/// `recv_timeout`: commands arriving before the deadline are handled, then the retry runs.
fn next_command(
    rx: &mpsc::Receiver<EngineCommand>,
    device_retry: &mut Option<Instant>,
) -> Option<EngineCommand> {
    if let Some(at) = *device_retry {
        let now = Instant::now();
        if now >= at {
            *device_retry = None;
            return Some(EngineCommand::DefaultOutputDeviceChanged { force: true });
        }
        match rx.recv_timeout(at - now) {
            Ok(EngineCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Ok(cmd) => return Some(cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                *device_retry = None;
                return Some(EngineCommand::DefaultOutputDeviceChanged { force: true });
            }
        }
    }
    match rx.recv() {
        Ok(EngineCommand::Shutdown) | Err(_) => None,
        Ok(cmd) => Some(cmd),
    }
}

/// Startup: waits until "device + config + playable stream" are all ready, buffering all commands
/// meanwhile. Device enumeration succeeding does not mean a stream can be built (exclusive access,
/// format negotiation, USB transients can fail at `build_output_stream` / `play`), so stream
/// success is part of the wait condition. Commands are buffered, not dropped: a cold-start default
/// device may not exist yet while the frontend already sends `UpdateTimeline` / `PlayFrom` /
/// `SeekSec`. With no output device the command channel stays alive and the retry backs off
/// from 250 ms to 2 s. See the design notes.
fn wait_for_output_stream<F>(
    rx: &mpsc::Receiver<EngineCommand>,
    worker_ready: &AtomicBool,
    mut build: F,
) -> Option<StartupStream>
where
    F: FnMut(cpal::Device, cpal::SupportedStreamConfig) -> Result<cpal::Stream, String>,
{
    // Ready even without an output path: the caller waits for the worker to be up, not for sound.
    worker_ready.store(true, Ordering::Release);
    let mut buffered: VecDeque<EngineCommand> = VecDeque::new();
    let mut backoff = Duration::from_millis(250);
    loop {
        let host = cpal::default_host();
        if let Some(device) = host.default_output_device() {
            if let Ok(config) = device.default_output_config() {
                let sample_rate = config.sample_rate().max(1);
                let identity = OutputDeviceIdentity::from_device(&device, &config);
                match build(device, config) {
                    Ok(stream) => match stream.play() {
                        Ok(()) => {
                            return Some(StartupStream {
                                stream,
                                sample_rate,
                                identity,
                                buffered,
                            })
                        }
                        Err(error) => {
                            log::error!("AudioEngine: stream.play failed: {error}; will retry")
                        }
                    },
                    Err(error) => log::error!("AudioEngine: {error}; will retry"),
                }
            }
        }
        // Failure (or no device yet): wait on the command channel; commands are buffered.
        match rx.recv_timeout(backoff) {
            Ok(EngineCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Ok(cmd) => {
                if !matches!(cmd, EngineCommand::RenderedClipsChanged) {
                    buffered.push_back(cmd);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(2));
    }
}

fn reset_track_meter_state(
    meter_state: &Arc<Mutex<HashMap<String, TrackMeterValue>>>,
    meter_generation: &Arc<AtomicU64>,
) {
    let mut state = meter_state.lock_or_recover();
    state.clear();
    meter_generation.fetch_add(1, Ordering::Relaxed);
}

fn idle_track_meter_state(
    meter_state: &Arc<Mutex<HashMap<String, TrackMeterValue>>>,
    meter_generation: &Arc<AtomicU64>,
) {
    let mut state = meter_state.lock_or_recover();
    for value in state.values_mut() {
        value.peak_linear = 0.0;
    }
    meter_generation.fetch_add(1, Ordering::Relaxed);
}

/// All mutable state of the worker thread, passed through the command handlers.
struct EngineWorkerState<'a> {
    sr: u32,
    is_playing: &'a Arc<AtomicBool>,
    /// Play-start wait-for-render flag (worker-side reference of the RT atomic, see
    /// [`AudioEngine::play_start_wait`]).
    play_start_wait: &'a Arc<AtomicBool>,
    target: &'a Arc<Mutex<Option<String>>>,
    base_frames: &'a Arc<AtomicU64>,
    position_frames: &'a Arc<AtomicU64>,
    duration_frames: &'a Arc<AtomicU64>,
    snapshot: &'a Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &'a Arc<ArcSwap<LiveGainFrame>>,
    /// Preview target of the current gesture (read/written by the worker thread only).
    live_gain_targets: &'a mut Option<GainPreviewState>,
    /// Retirement stage for swapped-out preview frames (never destroy on the audio thread).
    retired_live_gains: &'a mut RetirementKeeper<Arc<LiveGainFrame>>,
    cache: &'a Arc<Mutex<ByteBudgetCache<(PathBuf, u32), ResampledStereo>>>,
    stretch_cache: &'a Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>>,
    stretch_inflight: &'a Arc<Mutex<HashSet<StretchKey>>>,
    stretch_tx: &'a mpsc::Sender<StretchJob>,
    resources: &'a ResourceManager,
    tx: &'a mpsc::Sender<EngineCommand>,
    /// The previous timeline. An `Arc` because it is cloned whole on two hot paths
    /// (`handle_rendered_clips_changed`, once per finished clip, and `ScheduleDynLevelAnalysis`);
    /// the clone becomes a refcount bump instead of an MB-sized deep copy.
    last_timeline: &'a mut Option<Arc<TimelineState>>,
    last_play_file: &'a mut Option<(PathBuf, f64, String)>,
    /// Retirement stage for swapped-out snapshots (see [`crate::rt_retirement`]): hand the old
    /// value to it, never let `ArcSwap::store` drop it (the destructor would run on the RT thread).
    retired_snapshots: &'a mut RetirementKeeper<Arc<EngineSnapshot>>,
    /// Optional Tauri app handle, used to push events to the frontend
    app_handle: Option<tauri::AppHandle>,
    meter_state: &'a Arc<Mutex<HashMap<String, TrackMeterValue>>>,
    meter_generation: &'a Arc<AtomicU64>,
}

// --- Command handlers ---

fn handle_stop(s: &mut EngineWorkerState) {
    s.is_playing.store(false, Ordering::Relaxed);
    // Clear the start wait: a user stop during the wait takes effect immediately, no auto start.
    s.play_start_wait.store(false, Ordering::Relaxed);
    *s.target.lock_or_recover() = None;
    // Stop is not reset-to-zero: `position_frames` keeps the real stop point and the next
    // `play_original` starts from there (natural end freezes the position too, so one "stop"
    // must not have two exclusive states). File preview is the one exception: its position is
    // "offset in file + played" (`base_frames` non-zero), with no "continue later" semantics.
    if s.last_play_file.is_some() {
        s.base_frames.store(0, Ordering::Relaxed);
        s.position_frames.store(0, Ordering::Relaxed);
    } else {
        // Timeline playback: base is always 0 (absolute frames), position unchanged.
        s.base_frames.store(0, Ordering::Relaxed);
    }
    *s.last_play_file = None;
    *s.live_gain_targets = None;
    let snap = s.snapshot.load_full();
    publish_live_gain_frame(s, &snap);
    idle_track_meter_state(s.meter_state, s.meter_generation);
    // Start-wait pad suppression is cleared when the playback session ends: the set means "which
    // clips were not ready at this start" (see synth_clip_cache); leftovers would wrongly forbid
    // padding in the next session. The next play_original re-registers it.
    synth_clip_cache::clear_pad_suppressed_clips();
    // pending_rendered_keys is not cleared on stop: keys are removed on render invalidation (see
    // invalidate_clip_all_caches) and stay consistent with cache entries; clearing would make the
    // next first snapshot judge rendered clips unrendered, a pointless silent start wait.
}

/// Atomic start: sets playing right after writing the absolute position, avoiding a window of
/// "is_playing=true but the position is still old". `sec = None` (`PlayFromCurrent`) resolves the
/// position **here**, after the worker applied all earlier SeekSec / UpdateTimeline, so
/// `base + position` is the true start point (an IPC thread would read a stale value).
fn handle_play_from(s: &mut EngineWorkerState, sec: Option<f64>) {
    let sec = match sec {
        Some(sec) => sec,
        None => {
            let sr = s.sr.max(1) as f64;
            s.base_frames
                .load(Ordering::Relaxed)
                .saturating_add(s.position_frames.load(Ordering::Relaxed)) as f64
                / sr
        }
    };
    let sec = sec.max(0.0);
    let frame = (sec * s.sr as f64).round().max(0.0) as u64;
    s.base_frames.store(0, Ordering::Relaxed);
    s.position_frames.store(frame, Ordering::Relaxed);
    s.is_playing.store(true, Ordering::Relaxed);
    s.play_start_wait.store(false, Ordering::Relaxed);
    *s.target.lock_or_recover() = Some("original".to_string());
    *s.last_play_file = None;
    reset_track_meter_state(s.meter_state, s.meter_generation);
}

/// Resources that must be invalidated wholesale after a sample-rate change: decode/resample
/// caches (indexed by `(path, out_rate)`, old entries never hit) and stretch caches (same), and
/// the whole-clip render cache (indexed by `clip_id` but holding PCM **rendered at the output
/// rate**, so leftovers would count as hits and play at a wrong speed and pitch).
fn invalidate_sample_rate_bound_caches(s: &EngineWorkerState, old_sr: u32, new_sr: u32) {
    if old_sr == new_sr {
        return;
    }
    // Clear poisoned locks too: skipping would leave old-rate PCM in the caches, exactly the
    // "wrong speed/pitch after a device switch" this function exists to prevent.
    s.cache.lock_or_recover().clear();
    s.stretch_cache.lock_or_recover().clear();
    s.stretch_inflight.lock_or_recover().clear();
    synth_clip_cache::global_rendered_clip_cache()
        .lock_or_recover()
        .clear();
    synth_clip_cache::clear_pending_rendered_keys();
}

/// Switches the default output device **transactionally**: the old stream stays alive until the
/// new one is built and playing (the old code dropped the old stream first, leaving "old stream
/// gone, new stream None, identity already new" on any failure, with no self-healing).
/// Order (any failure keeps the status quo and lets the caller schedule a retry):
/// 1. prebuild the snapshot at the new rate (unpublished);
/// 2. prebuild the new stream (the old one still sounds);
/// 3. pause the old stream and play the new one; on failure restore the old and return an error;
/// 4. only after full success commit atomics / snapshot / identity and drop the old stream.
fn handle_default_output_device_changed(
    s: &mut EngineWorkerState,
    stream: &mut Option<cpal::Stream>,
    sr: &mut u32,
    current_output: &mut Option<OutputDeviceIdentity>,
    is_playing: Arc<AtomicBool>,
    play_start_wait: Arc<AtomicBool>,
    position_frames: Arc<AtomicU64>,
    duration_frames: Arc<AtomicU64>,
    sample_rate: Arc<AtomicU32>,
    meter_bus: Arc<TrackMeterBus>,
    metro: Arc<metronome::MetronomeRt>,
    tx: &mpsc::Sender<EngineCommand>,
    force: bool,
) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|error| format!("default_output_config failed: {error}"))?;
    let identity = OutputDeviceIdentity::from_device(&device, &supported);
    // `force` skips the identity comparison: RT stream errors and retries must rebuild even when
    // the identity is unchanged (falling back to the same device is common).
    if !force && !output_device_changed(current_output.as_ref(), Some(&identity)) {
        return Ok(());
    }

    let was_playing = is_playing.load(Ordering::Relaxed);
    let old_sr = (*sr).max(1);
    let old_base = s.base_frames.load(Ordering::Relaxed);
    let old_position = s.position_frames.load(Ordering::Relaxed);
    let audible_sec = (old_base + old_position) as f64 / old_sr as f64;
    let new_sr = supported.sample_rate().max(1);

    // 1) Prebuild the snapshot (unpublished).
    let new_snapshot = if let Some(timeline) = s.last_timeline.as_ref() {
        build_snapshot(
            timeline,
            new_sr,
            s.cache,
            s.stretch_cache,
            gain::GainScope::AppOwned,
        )
    } else if let Some((path, _offset, _target)) = s.last_play_file.as_ref() {
        // Do not add the offset twice: `handle_play_file` sets `base_frames` to `offset * sr`, so
        // `audible_sec` already includes it; adding it again doubles the preview position.
        build_snapshot_for_file(path, new_sr, audible_sec.max(0.0), s.cache)
    } else {
        EngineSnapshot::empty(new_sr)
    };
    let new_duration_frames = new_snapshot.duration_frames;

    // 2) Prebuild the stream (the old stream is untouched).
    let channels = supported.channels() as usize;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let new_stream = build_output_stream(OutputStreamArgs {
        device,
        config,
        sample_format,
        channels,
        snapshot: s.snapshot.clone(),
        live_gain: s.live_gain.clone(),
        is_playing: is_playing.clone(),
        play_start_wait: play_start_wait.clone(),
        position_frames: position_frames.clone(),
        duration_frames: duration_frames.clone(),
        meter_bus,
        metro,
        tx: tx.clone(),
    })?;

    // 3) Switch playback: stop the old stream first; if the new one cannot start, restore the old
    // ("a failed switch equals none"). Hold is_playing false first: once `play()` returns the new
    // stream's callback may read atomics still in the old-rate domain and sound at the old position
    // (a pop); false makes its first blocks take the not-playing branch; step 4 restores playback.
    let was_audible = was_playing;
    if was_audible {
        is_playing.store(false, Ordering::Relaxed);
    }
    if let Some(old_stream) = stream.as_ref() {
        let _ = old_stream.pause();
    }
    if let Err(error) = new_stream.play() {
        if let Some(old_stream) = stream.as_ref() {
            let _ = old_stream.play();
        }
        if was_audible {
            is_playing.store(true, Ordering::Relaxed);
        }
        return Err(format!("new output stream play failed: {error}"));
    }

    // 4) Commit.
    let (new_base, new_position) =
        super::device_watch::rescale_position_frames(old_base, old_position, old_sr, new_sr);
    *sr = new_sr;
    s.sr = new_sr;
    sample_rate.store(new_sr, Ordering::Relaxed);
    s.base_frames.store(new_base, Ordering::Relaxed);
    s.position_frames.store(new_position, Ordering::Relaxed);
    duration_frames.store(new_duration_frames, Ordering::Relaxed);
    publish_snapshot(s, new_snapshot);
    s.play_start_wait.store(false, Ordering::Relaxed);
    if let Some((_, offset, _)) = s.last_play_file.as_mut() {
        *offset = audible_sec.max(0.0);
    }
    *current_output = Some(identity);
    if let Some(old_stream) = stream.replace(new_stream) {
        let _ = old_stream.pause();
        drop(old_stream);
    }
    is_playing.store(was_playing, Ordering::Relaxed);

    // 5) Sample rate changed: sr-bound resources are invalidated (the command layer rebuilds the
    // metronome click table).
    invalidate_sample_rate_bound_caches(s, old_sr, new_sr);
    // Whole-clip renders were cleared and must be re-rendered, or playback parks waiting.
    if old_sr != new_sr {
        synth_clip_cache::clear_pad_suppressed_clips();
    }
    Ok(())
}

fn handle_seek_sec(s: &mut EngineWorkerState, sec: f64) {
    let sec = sec.max(0.0);
    let frame = (sec * s.sr as f64).round().max(0.0) as u64;
    // Timeline playback reports absolute position via position_frames.
    s.base_frames.store(0, Ordering::Relaxed);
    s.position_frames.store(frame, Ordering::Relaxed);
}

fn handle_set_playing(s: &mut EngineWorkerState, playing: bool, target: Option<String>) {
    s.is_playing.store(playing, Ordering::Relaxed);
    // The wait flag is decided dynamically by the audio callback; the command side always resets
    // it, so a new session / stop starts from "not waiting".
    s.play_start_wait.store(false, Ordering::Relaxed);
    *s.target.lock_or_recover() = target;
    if playing {
        reset_track_meter_state(s.meter_state, s.meter_generation);
    } else {
        idle_track_meter_state(s.meter_state, s.meter_generation);
    }
}

/// Render results changed: rebuilds the snapshot from the current last_timeline and swaps it in.
/// The only mechanism that releases "wait in place for render" (see
/// [`EngineCommand::RenderedClipsChanged`]): pushed once per finished Clip, and the audio callback
/// re-judges readiness in the next block. Deliberately the **minimal path** (no play/pause
/// decision or pitch scheduling side effects of `handle_update_timeline`): it is sent at high
/// frequency during a render pass, so it must be idempotent, side-effect free, feedback-loop free.
fn handle_rendered_clips_changed(s: &mut EngineWorkerState) {
    let Some(tl) = s.last_timeline.clone() else {
        return;
    };
    let snap = build_snapshot(
        &tl,
        s.sr,
        s.cache,
        s.stretch_cache,
        gain::GainScope::AppOwned,
    );
    s.duration_frames
        .store(snap.duration_frames, Ordering::Relaxed);
    publish_snapshot(s, snap);
    idle_track_meter_state(s.meter_state, s.meter_generation);
}

/// Table-lookup version of `TimelineState::resolve_root_track_id`: the original walks the parent
/// chain with a `String` allocation per hop in per-clip loops, while the prebuilt `root_track_map`
/// is O(1). Equivalent: unknown track ids return themselves (`unwrap_or(track_id)`), an empty id
/// returns `None`; pinned by `hifishifter-kernel/tests/root_track_map.rs`.
fn root_of(roots: &HashMap<&str, &str>, track_id: &str) -> Option<String> {
    if track_id.trim().is_empty() {
        return None;
    }
    Some(roots.get(track_id).copied().unwrap_or(track_id).to_string())
}

/// Whether a track parameter change affects the **underlying synthesis output**. The common
/// mix-level curves (volume / pan / dyn, incl. the old `hifigan_volume`) are excluded: they are
/// applied live at mix time, so a change only swaps in a snapshot and must **not** invalidate
/// synthesis caches or trigger a background re-render (it would interrupt the render thread
/// while dragging volume/dynamics).
fn track_params_affect_render(
    old: &crate::state::TrackParamsState,
    new: &crate::state::TrackParamsState,
) -> bool {
    old.frame_period_ms != new.frame_period_ms
        || old.pitch_orig != new.pitch_orig
        || old.pitch_edit != new.pitch_edit
        || old.tension_edit != new.tension_edit
        || extra_curves_affect_render(&old.extra_curves, &new.extra_curves)
        || old.extra_params != new.extra_params
}

/// Compares two sets of extra_curves, ignoring the common curves consumed only at mix time.
fn extra_curves_affect_render(
    old: &std::collections::HashMap<String, Vec<f32>>,
    new: &std::collections::HashMap<String, Vec<f32>>,
) -> bool {
    let mut keys: std::collections::HashSet<&str> = std::collections::HashSet::new();
    keys.extend(old.keys().map(|k| k.as_str()));
    keys.extend(new.keys().map(|k| k.as_str()));
    keys.into_iter().any(|key| {
        if renderer::common_params::is_common_mix_param(key) {
            return false;
        }
        old.get(key) != new.get(key)
    })
}

/// Whether a track-level **render setting** changed: synth algorithm and Compose both enter the
/// render key (see `build_rendered_hash_input`), so either change must re-render the track group.
/// A separate function because both are `Track` fields **outside** the clip-level comparison
/// (`render_shape_changed` looks at clips, `track_params_affect_render` at `TrackParamsState`);
/// missing one makes switching the algorithm look like "no change".
fn track_render_settings_differ(old: &crate::state::Track, new: &crate::state::Track) -> bool {
    old.pitch_analysis_algo != new.pitch_analysis_algo || old.compose_enabled != new.compose_enabled
}

/// Invalidates the synthesis cache of **all** clips under a root track group. Returns whether any
/// clip was invalidated: an empty group returns `false`, so callers skip an idle render pass.
fn invalidate_root_group_clips(tl: &TimelineState, root_id: Option<&str>) -> bool {
    let mut invalidated = false;
    for clip in &tl.clips {
        if tl.resolve_root_track_id(&clip.track_id).as_deref() == root_id {
            synth_clip_cache::invalidate_clip_all_caches(&clip.id);
            invalidated = true;
        }
    }
    invalidated
}

/// Target of the current preview gesture. seq is monotonic: a late packet cannot override it.
struct GainPreviewState {
    gesture_id: String,
    seq: u64,
    targets: Vec<GainPreviewTarget>,
}

#[derive(Default)]
struct ClipPreview<'a> {
    item_gain: Option<f32>,
    take_gain: Option<f32>,
    fade_in_sec: Option<f64>,
    fade_out_sec: Option<f64>,
    fade_in_shape: Option<f64>,
    fade_in_dir: Option<f64>,
    fade_out_shape: Option<f64>,
    fade_out_dir: Option<f64>,
    volume_curve_window: Option<&'a VolumeCurveWindow>,
}

fn preview_clip_gain(clip: &crate::state::Clip, item: Option<f32>, take: Option<f32>) -> f32 {
    let item = gain::clamp_gain(item.unwrap_or(clip.clip_gain));
    let take = gain::clamp_take_gain(take.unwrap_or(clip.gain()));
    let product = item * take;
    if product.is_finite() {
        product.clamp(-gain::GAIN_PRODUCT_MAX, gain::GAIN_PRODUCT_MAX)
    } else {
        1.0
    }
}

fn track_gain_with_overrides(
    track_id: &str,
    tracks_by_id: &HashMap<&str, &crate::state::Track>,
    overrides: &HashMap<&str, f32>,
) -> f32 {
    let mut gain = 1.0f32;
    let mut current = Some(track_id);
    let mut safety = 0;
    while let Some(id) = current {
        let Some(track) = tracks_by_id.get(id) else {
            break;
        };
        gain *= gain::clamp_gain(overrides.get(id).copied().unwrap_or(track.volume));
        current = track.parent_id.as_deref();
        safety += 1;
        if safety > 2048 {
            break;
        }
    }
    gain
}

fn build_live_fade(
    clip: &crate::state::Clip,
    preview: &ClipPreview<'_>,
    sample_rate: u32,
) -> LiveFade {
    let in_sec = preview
        .fade_in_sec
        .unwrap_or_else(|| clip.effective_fade_in_sec())
        .max(0.0);
    let out_sec = preview
        .fade_out_sec
        .unwrap_or_else(|| clip.effective_fade_out_sec())
        .max(0.0);
    let fade_in_frames = (in_sec * sample_rate as f64).round().max(0.0) as u64;
    let fade_out_frames = (out_sec * sample_rate as f64).round().max(0.0) as u64;
    let fade_in_shape = preview.fade_in_shape.unwrap_or(clip.fade_in_shape);
    let fade_in_dir = preview.fade_in_dir.unwrap_or(clip.fade_in_dir);
    let fade_out_shape = preview.fade_out_shape.unwrap_or(clip.fade_out_shape);
    let fade_out_dir = preview.fade_out_dir.unwrap_or(clip.fade_out_dir);
    LiveFade {
        fade_in_frames,
        fade_in_lut: (fade_in_frames > 0)
            .then(|| fade_curves::global_fade_lut(fade_in_shape, fade_in_dir, false)),
        fade_out_frames,
        fade_out_lut: (fade_out_frames > 0)
            .then(|| fade_curves::global_fade_lut(fade_out_shape, fade_out_dir, true)),
    }
}

/// Overlays a window override onto the base curve. Copying happens on the worker thread only;
/// RT only reads the Arc.
fn build_live_curve(
    base: Option<&[f32]>,
    window: Option<&VolumeCurveWindow>,
    frames: usize,
    default_value: f32,
) -> Arc<Vec<f32>> {
    let mut curve = base
        .map(|values| values.to_vec())
        .unwrap_or_else(|| vec![default_value; frames]);
    if curve.len() < frames {
        curve.resize(frames, default_value);
    }
    if let Some(window) = window {
        let stride = window.stride.max(1);
        for (index, value) in window.values.iter().enumerate() {
            if !value.is_finite() {
                continue;
            }
            let frame = window
                .start_frame
                .saturating_add(index.saturating_mul(stride));
            if frame < curve.len() {
                curve[frame] = *value;
            }
        }
    }
    Arc::new(curve)
}

fn build_live_gain_frame(s: &EngineWorkerState, snap: &Arc<EngineSnapshot>) -> LiveGainFrame {
    let Some(tl) = s.last_timeline.as_ref() else {
        return LiveGainFrame::empty(snap.clone());
    };
    let Some(preview) = s.live_gain_targets.as_ref() else {
        return LiveGainFrame::empty(snap.clone());
    };

    let mut clip_targets: HashMap<&str, ClipPreview<'_>> = HashMap::new();
    let mut track_targets: HashMap<&str, f32> = HashMap::new();
    let mut track_curves: HashMap<&str, &VolumeCurveWindow> = HashMap::new();
    for target in &preview.targets {
        match target {
            GainPreviewTarget::Clip {
                clip_id,
                item_gain,
                take_gain,
                fade_in_sec,
                fade_out_sec,
                fade_in_shape,
                fade_in_dir,
                fade_out_shape,
                fade_out_dir,
                volume_curve_window,
            } => {
                let entry = clip_targets.entry(clip_id.as_str()).or_default();
                if item_gain.is_some() {
                    entry.item_gain = *item_gain;
                }
                if take_gain.is_some() {
                    entry.take_gain = *take_gain;
                }
                if fade_in_sec.is_some() {
                    entry.fade_in_sec = *fade_in_sec;
                }
                if fade_out_sec.is_some() {
                    entry.fade_out_sec = *fade_out_sec;
                }
                if fade_in_shape.is_some() {
                    entry.fade_in_shape = *fade_in_shape;
                }
                if fade_in_dir.is_some() {
                    entry.fade_in_dir = *fade_in_dir;
                }
                if fade_out_shape.is_some() {
                    entry.fade_out_shape = *fade_out_shape;
                }
                if fade_out_dir.is_some() {
                    entry.fade_out_dir = *fade_out_dir;
                }
                if volume_curve_window.is_some() {
                    entry.volume_curve_window = volume_curve_window.as_ref();
                }
            }
            GainPreviewTarget::Track { track_id, volume } => {
                track_targets.insert(track_id.as_str(), *volume);
            }
            GainPreviewTarget::TrackCurve {
                track_id,
                param_id,
                window,
            } => {
                if param_id == "volume" || param_id == "hifigan_volume" {
                    track_curves.insert(track_id.as_str(), window);
                }
            }
        }
    }

    let tracks_by_id: HashMap<&str, &crate::state::Track> = tl
        .tracks
        .iter()
        .map(|track| (track.id.as_str(), track))
        .collect();
    let clips_by_id: HashMap<&str, &crate::state::Clip> = tl
        .clips
        .iter()
        .map(|clip| (clip.id.as_str(), clip))
        .collect();
    let root_by_track = tl.root_track_map();
    let frame_period_ms = tl.frame_period_ms();
    let target_frames = tl.target_param_frames(frame_period_ms);

    // Only an item/take change changes dyn_orig; the track fader is not in the baseline.
    let mut affected_roots: HashSet<String> = HashSet::new();
    for (clip_id, target) in &clip_targets {
        if target.item_gain.is_none() && target.take_gain.is_none() {
            continue;
        }
        let Some(clip) = clips_by_id.get(clip_id) else {
            continue;
        };
        if let Some(root) = root_of(&root_by_track, &clip.track_id) {
            affected_roots.insert(root);
        }
    }
    let mut baseline_by_root: HashMap<String, Vec<f32>> = HashMap::new();
    for root in &affected_roots {
        let has_dyn = tl
            .params_by_root_track
            .get(root)
            .and_then(|entry| entry.extra_curves.get("dyn"))
            .is_some_and(|curve| curve.iter().any(|value| value.is_finite() && *value >= 0.0));
        if !has_dyn {
            continue;
        }
        let mut overrides: HashMap<String, f32> = HashMap::new();
        for clip in &tl.clips {
            if root_of(&root_by_track, &clip.track_id).as_deref() != Some(root.as_str()) {
                continue;
            }
            let target = clip_targets.get(clip.id.as_str());
            overrides.insert(
                clip.id.clone(),
                preview_clip_gain(
                    clip,
                    target.and_then(|value| value.item_gain),
                    target.and_then(|value| value.take_gain),
                ),
            );
        }
        let (baseline, _) = pitch_analysis::dyn_analysis::assemble_dyn_orig_from_cache_with_gains(
            tl,
            root,
            gain::GainScope::AppOwned,
            Some(&overrides),
        );
        baseline_by_root.insert(root.clone(), baseline);
    }

    let mut gains = vec![f32::NAN; snap.clips.len()];
    let mut dyn_curves: Vec<Option<Arc<renderer::common_params::AudioDynCurves>>> =
        vec![None; snap.clips.len()];
    let mut fades: Vec<Option<LiveFade>> = (0..snap.clips.len()).map(|_| None).collect();
    let mut volume_curves: Vec<Option<Arc<LiveCurve>>> =
        (0..snap.clips.len()).map(|_| None).collect();

    for (index, engine_clip) in snap.clips.iter().enumerate() {
        let Some(clip) = clips_by_id.get(engine_clip.clip_id.as_str()) else {
            continue;
        };
        let clip_preview = clip_targets.get(engine_clip.clip_id.as_str());
        let track_target = track_targets.get(engine_clip.track_id.as_str()).copied();
        let has_gain_override = clip_preview
            .is_some_and(|value| value.item_gain.is_some() || value.take_gain.is_some())
            || track_target.is_some();
        if has_gain_override {
            let audible = preview_clip_gain(
                clip,
                clip_preview.and_then(|value| value.item_gain),
                clip_preview.and_then(|value| value.take_gain),
            );
            let track_gain =
                track_gain_with_overrides(&clip.track_id, &tracks_by_id, &track_targets);
            gains[index] = audible * track_gain;
        }

        let root = root_of(&root_by_track, &clip.track_id);
        if let Some(root) = root.as_deref() {
            if let Some(baseline) = baseline_by_root.get(root) {
                if let Some(entry) = tl.params_by_root_track.get(root) {
                    if let Some(curve) = pitch_editing::common_dyn_curve_for_clip(entry, clip) {
                        let resolved = renderer::common_params::resolve_dyn_curves_for_audio(
                            curve,
                            Some(baseline),
                        );
                        if !resolved.target.is_empty() {
                            dyn_curves[index] = Some(Arc::new(resolved));
                        }
                    }
                }
            }
        }

        if let Some(preview) = clip_preview {
            if preview.fade_in_sec.is_some()
                || preview.fade_out_sec.is_some()
                || preview.fade_in_shape.is_some()
                || preview.fade_in_dir.is_some()
                || preview.fade_out_shape.is_some()
                || preview.fade_out_dir.is_some()
            {
                fades[index] = Some(build_live_fade(clip, preview, s.sr));
            }
        }

        let clip_window = clip_preview.and_then(|value| value.volume_curve_window);
        let track_window = root
            .as_deref()
            .and_then(|root| track_curves.get(root).copied());
        if clip_window.is_some() || track_window.is_some() {
            let clip_has_volume = clip.extra_curves.as_ref().is_some_and(|curves| {
                curves.contains_key("volume") || curves.contains_key("hifigan_volume")
            });
            if track_window.is_some() && clip_window.is_none() && clip_has_volume {
                continue;
            }
            let base = clip_window
                .and_then(|_| {
                    tl.params_by_root_track
                        .get(root.as_deref().unwrap_or(""))
                        .and_then(|entry| pitch_editing::common_volume_curve_for_clip(entry, clip))
                })
                .or_else(|| {
                    root.as_deref().and_then(|root| {
                        tl.params_by_root_track.get(root).and_then(|entry| {
                            entry
                                .extra_curves
                                .get("volume")
                                .or_else(|| entry.extra_curves.get("hifigan_volume"))
                                .map(Vec::as_slice)
                        })
                    })
                });
            let window = clip_window.or(track_window);
            volume_curves[index] = Some(Arc::new(LiveCurve {
                curve: build_live_curve(base, window, target_frames, 1.0),
                frame_period_ms,
            }));
        }
    }

    LiveGainFrame {
        snapshot: snap.clone(),
        gains: Arc::new(gains),
        dyn_curves: Arc::new(dyn_curves),
        fades: Arc::new(fades),
        volume_curves: Arc::new(volume_curves),
    }
}

fn publish_live_gain_frame(s: &mut EngineWorkerState, snap: &Arc<EngineSnapshot>) {
    let frame = if s.last_play_file.is_some() {
        LiveGainFrame::empty(snap.clone())
    } else {
        build_live_gain_frame(s, snap)
    };
    let old = s.live_gain.swap(Arc::new(frame));
    s.retired_live_gains.retire(old);
}

fn publish_snapshot(s: &mut EngineWorkerState, snap: EngineSnapshot) {
    let snap = Arc::new(snap);
    let old = s.snapshot.swap(snap.clone());
    s.retired_snapshots.retire(old);
    publish_live_gain_frame(s, &snap);
}

fn handle_set_gain_preview(
    s: &mut EngineWorkerState,
    gesture_id: String,
    seq: u64,
    targets: Vec<GainPreviewTarget>,
) {
    if let Some(current) = s.live_gain_targets.as_ref() {
        if current.gesture_id == gesture_id && seq <= current.seq {
            return;
        }
    }
    *s.live_gain_targets = Some(GainPreviewState {
        gesture_id,
        seq,
        targets,
    });
    let snap = s.snapshot.load_full();
    publish_live_gain_frame(s, &snap);
}

fn handle_clear_gain_preview(s: &mut EngineWorkerState, gesture_id: String) {
    let matches = s
        .live_gain_targets
        .as_ref()
        .is_some_and(|current| current.gesture_id == gesture_id);
    if !matches {
        return;
    }
    *s.live_gain_targets = None;
    let snap = s.snapshot.load_full();
    publish_live_gain_frame(s, &snap);
}

fn handle_update_timeline(s: &mut EngineWorkerState, tl: TimelineState) {
    // Assembling the DYN original-level baseline needs a mutable borrow of the timeline.
    let mut tl = tl;
    debug_eprintln!(
        "[engine] handle_update_timeline: tracks={}, clips={}",
        tl.tracks.len(),
        tl.clips.len()
    );

    // -- 1. synthesis cache invalidation --
    // When a root_track's pitch_edit curve changes, invalidate the synthesis cache of all its
    // clips so the next playback re-synthesizes. WORLD and ONNX share one synth_clip_cache. Used
    // for the background pre-render trigger: only when this update really invalidated a cache.
    let mut any_cache_invalidated = false;

    // Whether track-level render settings (synth algorithm / Compose) changed; see
    // `track_render_settings_differ`. With no last_timeline (first update) treat it as "all
    // changed", as `needs_pitch_schedule`'s `is_none_or` did; reused at the end so the two
    // decisions cannot drift.
    let mut track_render_settings_changed = s.last_timeline.is_none();

    // -- 0. index of the old timeline --
    // Built first because three places look up old values by id (deleted-clip test, clip-level
    // param comparison, track-level render-setting comparison); inline linear scans made the whole
    // function O(clips^2) + O(tracks^2). Build once and reuse.
    let old_clips_map: HashMap<&str, &crate::state::Clip> = s
        .last_timeline
        .as_ref()
        .map(|old_tl| old_tl.clips.iter().map(|c| (c.id.as_str(), c)).collect())
        .unwrap_or_default();
    let old_tracks_map: HashMap<&str, &crate::state::Track> = s
        .last_timeline
        .as_ref()
        .map(|old_tl| old_tl.tracks.iter().map(|t| (t.id.as_str(), t)).collect())
        .unwrap_or_default();
    // Two `track_id -> root_track_id` tables (old / new) for the per-clip loop below.
    let old_root_by_track: HashMap<&str, &str> = s
        .last_timeline
        .as_ref()
        .map(|old_tl| old_tl.root_track_map())
        .unwrap_or_default();
    // Used only by the synthesis-cache invalidation loop below. Its borrow must end before the DYN
    // section's mutable borrow of `tl` (NLL); a same-named table bound to the `Arc` is built later.
    let new_root_by_track: HashMap<&str, &str> = tl.root_track_map();

    if let Some(old_tl) = s.last_timeline.as_ref() {
        use std::collections::HashSet;

        let new_clip_ids: HashSet<&str> = tl.clips.iter().map(|c| c.id.as_str()).collect();

        // A deleted clip's caches are fully invalidated (no leftover pending keys / old renders).
        for old_clip in &old_tl.clips {
            if !new_clip_ids.contains(old_clip.id.as_str()) {
                synth_clip_cache::invalidate_clip_all_caches(&old_clip.id);
                any_cache_invalidated = true;
            }
        }

        for clip in &tl.clips {
            let old_clip = old_clips_map.get(clip.id.as_str()).copied();

            // Check whether the pitch_edit of the clip's track changed
            let pitch_changed = {
                // Resolve root_track_id first, or clips on child tracks cannot invalidate correctly
                let old_root = root_of(&old_root_by_track, &clip.track_id);
                let new_root = root_of(&new_root_by_track, &clip.track_id);

                let old_params = old_root.and_then(|r| old_tl.params_by_root_track.get(&r));
                let new_params = new_root.and_then(|r| tl.params_by_root_track.get(&r));

                match (old_params, new_params) {
                    (Some(old), Some(new)) => track_params_affect_render(old, new),
                    (None, Some(new)) => track_params_affect_render(&Default::default(), new),
                    (Some(_), None) => true, // track params removed
                    (None, None) => false,
                }
            };

            let render_shape_changed = old_clip
                .map(|old| {
                    old.source_path() != clip.source_path()
                        || old.track_id != clip.track_id
                        || (old.source_start_sec() - clip.source_start_sec()).abs() > 1e-6
                        || (old.source_end_sec() - clip.source_end_sec()).abs() > 1e-6
                        || (old.playback_rate() - clip.playback_rate()).abs() > 1e-6
                        || old.reversed() != clip.reversed()
                        || old.loop_enabled() != clip.loop_enabled()
                        // A channel-mode change alters the conditioning semantics (render input /
                        // fan-out / engine read mapping), like `reversed`: without it the engine
                        // sees no change and does not re-render.
                        || old.channel_mode() != clip.channel_mode()
                        || (old.length_sec - clip.length_sec).abs() > 1e-6
                        // Same-path file replacement: duration_frames / source_sample_rate and
                        // source_file_mtime (most reliable, set by replace_clip_sources). A moved
                        // position also changes the render window (`start_frame` is in the key);
                        // missing it pads with the PCM of the pre-move window.
                        || (old.start_sec - clip.start_sec).abs() > 1e-9
                        || old.duration_frames() != clip.duration_frames()
                        || old.source_sample_rate() != clip.source_sample_rate()
                        || old.source_file_mtime() != clip.source_file_mtime()
                        || old.active_take_id != clip.active_take_id
                        || old.source_file_fingerprint() != clip.source_file_fingerprint()
                        // Clip-level overrides (extra_curves / extra_params) replace the whole
                        // track-level params (`unwrap_or(&track)`), so compare them or stale
                        // effective params keep hitting the cache.
                        || old.extra_curves != clip.extra_curves
                        || old.extra_params != clip.extra_params
                        || old.formant_morph != clip.formant_morph
                })
                .unwrap_or(false);

            // Collect paths whose old source-file caches need cleaning (when the source changed)
            let mut stale_source_paths: Vec<String> = Vec::new();
            if let Some(old) = old_clip {
                let source_changed = old.source_path() != clip.source_path()
                    || old.duration_frames() != clip.duration_frames()
                    || old.source_sample_rate() != clip.source_sample_rate()
                    || old.source_file_mtime() != clip.source_file_mtime();
                if source_changed {
                    // Old source path (also cleaned when it differs from the new one)
                    if let Some(ref old_path) = old.source_path() {
                        if old.source_path() != clip.source_path() {
                            stale_source_paths.push(old_path.clone());
                        }
                    }
                    // Current source path (even the same path may hold changed content)
                    if let Some(ref cur_path) = clip.source_path() {
                        stale_source_paths.push(cur_path.clone());
                    }
                }
            }

            if render_shape_changed {
                // After source range / track / rate / length changes old renders cannot be reused.
                synth_clip_cache::invalidate_clip_all_caches(&clip.id);
                // Also invalidate the formant cache (keyed by clip_id + source_path)
                hifishifter_kernel::formant_cache::invalidate_formant_cache_for_clip(&clip.id);
                any_cache_invalidated = true;
            } else if pitch_changed {
                // On a pitch-curve-only change keep the latest full render (short seamless pad).
                synth_clip_cache::invalidate_clip_for_pitch_edit(&clip.id);
                any_cache_invalidated = true;
            }

            // -- clean path-level caches (decode + stretch + inflight) --
            // When a source changed (incl. same-path replacement) all path-keyed caches must be
            // invalidated; compare as strings (as handle_evict_source_path does).
            for stale_path in &stale_source_paths {
                // 1. Decode cache (LRU by byte budget)
                {
                    let mut cache = s.cache.lock_or_recover();
                    cache.invalidate_where(|(p, _)| {
                        p.to_string_lossy().as_ref() == stale_path.as_str()
                    });
                }

                // 2. Stretch cache
                {
                    let mut sc = s.stretch_cache.lock_or_recover();
                    sc.invalidate_where(|k| {
                        k.path.to_string_lossy().as_ref() == stale_path.as_str()
                    });
                }

                // 3. Stretch inflight
                {
                    let mut si = s.stretch_inflight.lock_or_recover();
                    let inflight_keys: Vec<StretchKey> = si
                        .iter()
                        .filter(|k| k.path.to_string_lossy().as_ref() == stale_path.as_str())
                        .cloned()
                        .collect();
                    for k in inflight_keys {
                        si.remove(&k);
                    }
                }
            }
        }

        // -- extra_params change detection --
        // When track-level extra_params (breath_enabled, synth_mode, ...) change, invalidate the
        // synthesis cache of all clips under that root and its children and trigger pre-render.
        // Must come after the clip loop so each root is checked once.
        for (root_id, new_params) in &tl.params_by_root_track {
            let old_extra_params = old_tl
                .params_by_root_track
                .get(root_id)
                .map(|p| &p.extra_params);
            if old_extra_params != Some(&new_params.extra_params) {
                debug_eprintln!(
                    "[engine] extra_params changed for root_track={}, invalidating all clips on this track group",
                    root_id
                );
                any_cache_invalidated |= invalidate_root_group_clips(&tl, Some(root_id.as_str()));
            }
        }

        // -- track render-setting changes (synth algorithm / Compose) --
        // Like extra_params: invalidate the whole group so the edit enters background rendering
        // (algorithm switch or Compose). Criterion: `track_render_settings_differ`; without this
        // check `any_cache_invalidated` stays false and pre-render never starts.
        for track in &tl.tracks {
            let changed = match old_tracks_map.get(track.id.as_str()) {
                Some(old_track) => track_render_settings_differ(old_track, track),
                // A new track has no old value: treat as changed (as before).
                None => true,
            };
            if !changed {
                continue;
            }
            debug_eprintln!(
                "[engine] Track '{}' render settings changed (algo/compose), invalidating all clips on this track group",
                track.id
            );
            track_render_settings_changed = true;
            let root_id = tl.resolve_root_track_id(&track.id);
            any_cache_invalidated |= invalidate_root_group_clips(&tl, root_id.as_deref());
        }
    }

    // -- background pre-render trigger --
    // Only when this update_timeline really invalidated a cache (no feedback loop);
    // any_cache_invalidated is set by the clip change detection above. The switch only decides
    // "whether edits trigger automatically":
    // - a render pass already running -> **coalesced restart** regardless of the switch (the
    //   invalidation must reach the re-render, or a waiting transport never gets correct results);
    // - no pass running -> start only when the switch is on, **or the transport is playing**
    //   (waiting playback needs render results to be released, see the wait-in-place contract).
    if any_cache_invalidated {
        use std::sync::atomic::Ordering;
        let enabled = crate::commands::playback::AUTO_BG_RENDER_ENABLED.load(Ordering::Relaxed);
        let running = crate::commands::playback::BG_RENDER_ACTIVE.load(Ordering::Relaxed);
        let transport_playing = s.is_playing.load(Ordering::Relaxed);
        if running {
            // A render is already running: request a coalesced restart (no immediate cancel, so
            // invalidation storms do not keep interrupting it); the render loop decides at a clip
            // boundary whether to upgrade to a cancel.
            debug_eprintln!("[engine] bg render already running, requesting coalesced restart ({} clips invalidated)", tl.clips.len());
            crate::commands::playback::request_bg_render_restart();
        } else if (enabled || transport_playing) && !tl.clips.is_empty() {
            debug_eprintln!(
                "[engine] auto-triggering background render ({} clips invalidated, transport_playing={})",
                tl.clips.len(),
                transport_playing
            );
            if let Some(app) = s.app_handle.as_ref() {
                crate::commands::playback::request_background_render(app);
            }
        }
    }

    // -- DYN original-level baseline assembly / scheduling --
    // Dynamics is a **mix-level** parameter that works even without Compose, so its analysis
    // trigger differs from pitch: whenever a root group has a valid dyn curve the baseline must be
    // ready (else gain stays 1.0 and the drawn curve "does nothing"). This edits the `tl` about to
    // be swapped in, so the snapshot carries the new baseline at once; on a cache miss it joins
    // `needs_pitch_schedule` below. Position: the mutable borrow of `tl` must finish before shared
    // borrows such as `moved_clip_ids` are created.
    let mut dyn_needs_analysis = false;
    {
        // Collect root tracks needing a baseline: **dyn already drawn**, or the **dynamics panel
        // open** (registered by the frontend, see `pitch_analysis::clip_jobs::dyn_needs_level_analysis`). Neither
        // looks at compose_enabled: dynamics is mix-level, tracks without synthesis need it too.
        let panel_open = match pitch_analysis::clip_jobs::dyn_panel_open_roots().lock() {
            Ok(roots) => roots.clone(),
            Err(e) => e.into_inner().clone(),
        };
        let roots_using_dyn: Vec<String> = tl
            .params_by_root_track
            .keys()
            .filter(|root| pitch_analysis::clip_jobs::dyn_needs_level_analysis(&tl, root))
            .cloned()
            .chain(panel_open)
            .collect::<std::collections::HashSet<String>>()
            .into_iter()
            .collect();
        for root in roots_using_dyn {
            if !pitch_analysis::assemble_dyn_orig_for_engine(
                &mut tl,
                &root,
                gain::GainScope::AppOwned,
            ) {
                dyn_needs_analysis = true;
            }
        }
    }

    // The mutable borrow of `tl` ends here (the DYN section is the last writer). Wrapped in an
    // `Arc`, "store into last_timeline" and all later `&tl` reads share one copy, and `tl.clone()`
    // becomes a refcount bump (see the field comment).
    let tl = Arc::new(tl);
    // Root table bound to the `Arc`: the later per-clip loop looks it up (borrowing the Arc's
    // target coexists with `&tl.tracks` reads).
    let new_root_by_track: HashMap<&str, &str> = tl.root_track_map();

    // -- 3. clips whose clip_pitch_data must be resent --
    // The criterion is centralized in `clip_pitch_data_needs_emit`: the curve is cut to
    // `[start_sec, start_sec + length_sec)` and resampled before pushing, so **any** edit changing
    // "what plays / when" (incl. **new** clips) must resend; missed cases left stale curves
    // ("pitch-line ghosts") in the parameter editor.
    let pitch_emit_clip_ids: std::collections::HashSet<&str> = tl
        .clips
        .iter()
        .filter(|clip| {
            clip_pitch_data_needs_emit(old_clips_map.get(clip.id.as_str()).copied(), clip)
        })
        .map(|clip| clip.id.as_str()) // zero-copy
        .collect();

    // -- 4. detect pitch-related changes (must happen before last_timeline is updated) --
    // Detect changes at both clip level AND track level (pitch_edit lives in params_by_root_track).
    let track_pitch_edit_changed = s.last_timeline.as_ref().is_some_and(|old_tl| {
        tl.params_by_root_track.iter().any(|(root_id, new_params)| {
            old_tl
                .params_by_root_track
                .get(root_id)
                .is_none_or(|old_params| old_params.pitch_edit != new_params.pitch_edit)
        })
    });

    let clip_changed = track_pitch_edit_changed
        || tl.clips.iter().any(|clip| {
            match old_clips_map.get(clip.id.as_str()) {
                None => true, // new clip
                Some(old) => clip_pitch_params_changed(old, clip),
            }
        });

    // Detect track-level changes. Reuse `track_render_settings_changed` computed at the function
    // start (same conclusion; recomputing costs another O(tracks^2) lookup and may drift).
    let has_last_timeline = s.last_timeline.is_some();

    if !has_last_timeline {
        debug_eprintln!(
            "[engine] First timeline update (no last_timeline), forcing pitch schedule"
        );
    }

    // -- DYN baseline assembly / scheduling --
    // The actual assembly was done above; only the scheduling decision joins here. It only answers
    // "re-run the audio analysis?", separate from "resend the curve?": move / trim / split need no
    // re-analysis (content cache hit) but must resend the curve (see the single emit point below).
    let needs_pitch_schedule = clip_changed || track_render_settings_changed || dyn_needs_analysis;

    *s.last_timeline = Some(tl.clone());
    *s.last_play_file = None;

    // Pre-request decoded PCM for all audible clips (async, non-blocking).
    {
        let track_gain = super::snapshot::compute_track_gains(&tl.tracks);
        // Avoid String heap allocations in the hot loop, use &str directly
        let mut audible_tracks: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for (&tid, (_gain, muted, solo_ok)) in &track_gain {
            if !*muted && *solo_ok {
                audible_tracks.insert(tid);
            }
        }
        for clip in &tl.clips {
            if clip.muted {
                continue;
            }
            if !audible_tracks.contains(clip.track_id.as_str()) {
                continue;
            }
            let Some(source_path) = clip.source_path().as_ref() else {
                continue;
            };
            let path = Path::new(source_path);
            if !super::io::is_audio_path(path) {
                continue;
            }
            let _ = s.resources.get_or_request(path, s.sr);
        }
    }

    // Schedule stretch work in background (do not block snapshot build).
    if hifishifter_kernel::sstretch::is_available() {
        schedule_stretch_jobs(
            &tl,
            s.sr,
            s.stretch_tx,
            s.stretch_inflight.as_ref(),
            s.stretch_cache,
            s.app_handle.as_ref(),
        );
    }

    // Asynchronously precompute pitch MIDI of all visible clips (computed in the background on a
    // cache miss; ClipPitchReady triggers a snapshot rebuild without blocking this build). A
    // stretched PCM is preferred as analysis input. Optimization: call schedule_clip_pitch_jobs
    // only when a pitch-relevant change or a new clip exists (skip on pure moves, avoiding useless
    // file-system I/O and cache lookups). The detection ran before last_timeline was updated.
    if needs_pitch_schedule {
        schedule_clip_pitch_jobs(&tl, s.tx, s.sr);
    }

    // Curve push (the single emit point). Independent of `needs_pitch_schedule` (which only
    // says "re-run the analysis"): move / trim / split need no re-analysis but must resend.
    if !pitch_emit_clip_ids.is_empty() {
        if let Some(app) = s.app_handle.as_ref() {
            for clip in tl
                .clips
                .iter()
                .filter(|c| pitch_emit_clip_ids.contains(c.id.as_str()))
            {
                emit_clip_pitch_data_for_clip(app, &tl, clip);
            }
        }
    }

    // -- pitch_orig assembly convergence guard --
    // Any clip edit invalidates the root-curve assembly key (`pitch_orig_key`), but only two
    // triggers reconverge it: (1) a clip's pitch-analysis-done callback (not coming again for an
    // already-analyzed source), (2) the frontend fetching the pitch parameter frame (not happening
    // while the panel sits on volume/pan). If both are cut the assembly never converges, the
    // background render's input-stability guard skips all clips of that root and a waiting
    // transport freezes forever. This mandatory UpdateTimeline exit schedules once: unconverged
    // roots are rebuilt on the spot, converged ones are a cheap key comparison.
    if let Some(app) = s.app_handle.as_ref() {
        let state = app.state::<crate::state::AppState>();
        let mut guarded_roots: std::collections::HashSet<String> = std::collections::HashSet::new();
        for clip in &tl.clips {
            if let Some(root) = root_of(&new_root_by_track, &clip.track_id) {
                if guarded_roots.insert(root.clone()) {
                    pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
                }
            }
        }
    }

    let snap = build_snapshot(
        &tl,
        s.sr,
        s.cache,
        s.stretch_cache,
        gain::GainScope::AppOwned,
    );
    s.duration_frames
        .store(snap.duration_frames, Ordering::Relaxed);
    publish_snapshot(s, snap);
    idle_track_meter_state(s.meter_state, s.meter_generation);
}

fn handle_stretch_ready(s: &mut EngineWorkerState, key: StretchKey) {
    s.stretch_inflight.lock_or_recover().remove(&key);

    // After stretching, pitch analysis does not depend on the stretched PCM (it analyses the
    // source), so no invalidation or rescheduling. But clip_pitch_data must be re-cut and
    // resampled from the full cache (the rate may have changed) and pitch_orig re-assembled.
    if let Some(tl) = s.last_timeline.as_ref() {
        if let Some(app) = s.app_handle.as_ref() {
            let state = app.state::<crate::state::AppState>();
            let mut root_track_ids: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let root_by_track = tl.root_track_map();
            for clip in &tl.clips {
                if let Some(src) = clip.source_path().as_deref() {
                    if std::path::Path::new(src) == key.path.as_path() {
                        // Push this clip's pitch data again (cut + resample from the full cache)
                        emit_clip_pitch_data_for_clip(app, tl, clip);
                        if let Some(rt) = root_of(&root_by_track, &clip.track_id) {
                            root_track_ids.insert(rt);
                        }
                    }
                }
            }
            // Re-trigger the pitch_orig assembly push
            for rt in &root_track_ids {
                pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, rt);
            }
        }
    }

    if let Some(tl) = s.last_timeline.as_ref() {
        let snap = build_snapshot(
            tl,
            s.sr,
            s.cache,
            s.stretch_cache,
            gain::GainScope::AppOwned,
        );
        s.duration_frames
            .store(snap.duration_frames, Ordering::Relaxed);
        publish_snapshot(s, snap);
        idle_track_meter_state(s.meter_state, s.meter_generation);
    }
}

fn handle_clip_pitch_ready(s: &mut EngineWorkerState, clip_id: String) {
    debug_eprintln!("[engine] handle_clip_pitch_ready: clip_id={}", clip_id);
    // The async clip pitch MIDI precompute finished (full source audio), the cache is ready. Push a
    // ClipPitchData event to the frontend (rate==1 sends all, rate!=1 cuts + resamples).
    if let Some(app) = s.app_handle.as_ref() {
        if let Some(tl) = s.last_timeline.as_ref() {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                debug_eprintln!("[engine] Found clip in timeline, emitting clip_pitch_data");
                emit_clip_pitch_data_for_clip(app, tl, clip);
                debug_eprintln!("[engine] clip_pitch_data emitted successfully");
            } else {
                debug_eprintln!("[engine] Clip not found in timeline");
            }
        }
    }

    // Whenever a clip's analysis finishes, try to reassemble the overall pitch line (pitch_orig)
    // with the "topmost clip wins" strategy, read from the cache without re-analysis.
    debug_eprintln!("[engine] Calling maybe_schedule_pitch_orig");
    if let Some(app) = s.app_handle.as_ref() {
        if let Some(tl) = s.last_timeline.as_ref() {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                let root_track_id = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();
                if !root_track_id.is_empty() {
                    let state = app.state::<crate::state::AppState>();
                    pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_track_id);
                    debug_eprintln!("[engine] maybe_schedule_pitch_orig called");
                }
            }
        }
    }

    debug_eprintln!("[engine] Building snapshot...");
    if let Some(tl) = s.last_timeline.as_ref() {
        let snap = build_snapshot(
            tl,
            s.sr,
            s.cache,
            s.stretch_cache,
            gain::GainScope::AppOwned,
        );
        debug_eprintln!(
            "[engine] Snapshot built successfully, duration_frames={}",
            snap.duration_frames
        );
        s.duration_frames
            .store(snap.duration_frames, Ordering::Relaxed);
        publish_snapshot(s, snap);
        idle_track_meter_state(s.meter_state, s.meter_generation);
        debug_eprintln!("[engine] Snapshot stored, handle_clip_pitch_ready done");

        // If background pre-render skipped some clips because pitch analysis was unfinished, the
        // cache is ready now: trigger a render so the first play does not need to re-render. Same
        // rule as handle_update_timeline ("switch on || transport playing"): on-demand renders rely
        // on these clips too, or a waiting transport freezes until the user presses play again. The
        // flag is consumed before branching, and not restored when there is nothing to do (a stale
        // flag would trigger an extra render once AUTO is enabled later).
        if crate::commands::playback::BG_RENDER_PITCH_PENDING
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            if let Some(app) = s.app_handle.as_ref() {
                let auto_enabled = crate::commands::playback::AUTO_BG_RENDER_ENABLED
                    .load(std::sync::atomic::Ordering::Relaxed);
                if auto_enabled {
                    let _ = crate::commands::playback::request_background_render(app);
                } else if s.is_playing.load(std::sync::atomic::Ordering::Relaxed) {
                    crate::commands::playback::ensure_render_pass_running(app);
                }
            }
        }
    }
}

/// Invalidates all decode and stretch cache entries of a source path. Sent straight to the engine
/// by the command handler when a source is replaced (`replace_clip_source`), so the caches are
/// cleared before `UpdateTimeline` is handled and `build_snapshot` never uses old data.
fn handle_evict_source_path(s: &mut EngineWorkerState, path: &str) {
    // 1. Decode cache (LRU by byte budget), compared as strings for differing PathBuf forms
    {
        let mut cache = s.cache.lock_or_recover();
        let before = cache.len();
        cache.invalidate_where(|(p, _)| p.to_string_lossy().as_ref() == path);
        let evicted = before - cache.len();
        if evicted > 0 {
            debug_eprintln!(
                "[engine:evict] decode cache: evicted {} entries for path={}",
                evicted,
                path
            );
        }
    }

    // 2. Stretch cache
    {
        let mut sc = s.stretch_cache.lock_or_recover();
        let before = sc.len();
        sc.invalidate_where(|k| k.path.to_string_lossy().as_ref() == path);
        let evicted = before - sc.len();
        if evicted > 0 {
            debug_eprintln!(
                "[engine:evict] stretch cache: evicted {} entries for path={}",
                evicted,
                path
            );
        }
    }

    // 3. Stretch inflight
    {
        let mut si = s.stretch_inflight.lock_or_recover();
        let inflight_keys: Vec<StretchKey> = si
            .iter()
            .filter(|k| k.path.to_string_lossy().as_ref() == path)
            .cloned()
            .collect();
        for k in &inflight_keys {
            si.remove(k);
        }
        if !inflight_keys.is_empty() {
            log::warn!(
                "[engine:evict] stretch inflight: removed {} entries for path={}",
                inflight_keys.len(),
                path
            );
        }
    }
}

fn handle_audio_ready(s: &mut EngineWorkerState, _key: super::types::AudioKey) {
    // A decoded/resampled buffer became available.
    // Requeue stretch work now that the source PCM cache exists, then rebuild the snapshot so
    // plain-audio clips can swap from playback_rate fallback to the selected external stretcher.
    if let Some(tl) = s.last_timeline.as_ref() {
        schedule_stretch_jobs(
            tl,
            s.sr,
            s.stretch_tx,
            s.stretch_inflight,
            s.stretch_cache,
            s.app_handle.as_ref(),
        );
        let snap = build_snapshot(
            tl,
            s.sr,
            s.cache,
            s.stretch_cache,
            gain::GainScope::AppOwned,
        );
        s.duration_frames
            .store(snap.duration_frames, Ordering::Relaxed);
        publish_snapshot(s, snap);
        idle_track_meter_state(s.meter_state, s.meter_generation);
    } else if let Some((path, offset_sec, _target)) = s.last_play_file.as_ref() {
        let snap = build_snapshot_for_file(path.as_path(), s.sr, *offset_sec, s.cache);
        s.duration_frames
            .store(snap.duration_frames, Ordering::Relaxed);
        publish_snapshot(s, snap);
        idle_track_meter_state(s.meter_state, s.meter_generation);
    }
}

fn handle_play_file(s: &mut EngineWorkerState, path: PathBuf, offset_sec: f64, target: String) {
    *s.last_timeline = None;
    *s.last_play_file = Some((path.clone(), offset_sec, target.clone()));
    *s.live_gain_targets = None;

    // Request decode asynchronously (snapshot building is cache-only).
    let _ = s.resources.get_or_request(path.as_path(), s.sr);

    // Represent the file as a single clip in a snapshot.
    let snap = build_snapshot_for_file(&path, s.sr, offset_sec, s.cache);
    s.duration_frames
        .store(snap.duration_frames, Ordering::Relaxed);
    publish_snapshot(s, snap);
    // File playback reports absolute position via base_sec + position_sec.
    let base = (offset_sec.max(0.0) * s.sr as f64).round().max(0.0) as u64;
    s.base_frames.store(base, Ordering::Relaxed);
    s.position_frames.store(0, Ordering::Relaxed);
    // Enter playback via handle_set_playing: it also resets the stop-intent flag (storing
    // is_playing directly would bypass it).
    handle_set_playing(s, true, Some(target));
}

// --- Helpers ---

/// Unified helper pushing clip pitch data. Curve construction and the resend criterion live in
/// the kernel (`pitch_analysis::curve::build_clip_pitch_curve` / `pitch_analysis::curve::clip_pitch_data_needs_emit`)
/// because the plugin must emit the same curve; two copies would drift.
pub(crate) fn build_clip_pitch_data_payload(
    tl: &crate::state::TimelineState,
    clip: &crate::state::Clip,
) -> Option<ClipPitchDataPayload> {
    let curve = pitch_analysis::curve::build_clip_pitch_curve(tl, clip, 5.0)?;
    Some(ClipPitchDataPayload {
        clip_id: curve.clip_id,
        curve_start_sec: curve.curve_start_sec,
        source_window_sec: curve.source_window_sec,
        midi_curve: curve.midi_curve,
        frame_period_ms: curve.frame_period_ms,
    })
}

fn emit_clip_pitch_data_for_clip(
    app: &tauri::AppHandle,
    tl: &crate::state::TimelineState,
    clip: &crate::state::Clip,
) {
    use tauri::Emitter;
    if let Some(payload) = build_clip_pitch_data_payload(tl, clip) {
        let _ = app.emit("clip_pitch_data", payload);
    }
}

/// Whether a clip's pitch-analysis-related parameters changed. Full-analysis strategy: only a
/// source change needs re-analysis; trim/rate changes do not (the full cache does not miss) and
/// `clip_pitch_data_needs_emit` resends the trimmed + resampled pitch data instead.
fn clip_pitch_params_changed(old: &crate::state::Clip, new: &crate::state::Clip) -> bool {
    old.source_path() != new.source_path()
        // Same-path replacement: a changed mtime means changed content, so re-analyse pitch
        || old.source_file_mtime() != new.source_file_mtime()
}

/// Whether this clip's `clip_pitch_data` must be resent. The criterion is the **visible window**
/// (the curve is cut to `[start_sec, start_sec + length_sec)` and resampled, see
/// `emit_clip_pitch_data_for_clip`), not the source file; and it compares bit-equal rather than
/// with a tolerance because it answers "did the user touch it". See the design notes.
fn clip_pitch_data_needs_emit(old: Option<&crate::state::Clip>, new: &crate::state::Clip) -> bool {
    // One criterion only: see `pitch_analysis::curve::clip_pitch_data_needs_emit`; the plugin emits the same
    // curve; two comparison lists let one side miss an item.
    pitch_analysis::curve::clip_pitch_data_needs_emit(old, new)
}

#[cfg(test)]
mod tests;
