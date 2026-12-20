//! Host playback clock published by the real-time callback; the GUI reads the approximately
//! latest block and `process` only performs atomic writes.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/transport.md
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering};

/// Lifetime of a host reading on the **wall clock** (150 ms, 4~5 host ticks of ~30 Hz). Needed
/// because `host_valid` is a set-only latch that would otherwise pin the audio thread's live
/// reading forever.
const HOST_READING_STALE_MS: u64 = 150;

/// Maximum advance (seconds) allowed for one sample during playback; larger jumps (observed
/// ~1.4 s) are impossible values. 0.5 s leaves a 15x margin over a host tick.
const MAX_PLAUSIBLE_ADVANCE_SEC: f64 = 0.5;

/// Lifetime of a host reading in **audio blocks** (about 8 blocks, ~85 ms at 48 kHz / 512
/// frames). The audio thread cannot read the wall clock, so it expresses progress in block numbers.
const HOST_STALE_BLOCKS: u64 = 8;

/// Longest wait for the host to act on a seek request (ARA playback requests are "typically
/// scheduled and executed with some delay", `ARAInterface.h:2157-2161`; 250 ms is mostly
/// too short).
const SEEK_TTL_MS: u64 = 1000;

/// A seek counts as **landed** when the host's reported position is within this distance of the
/// target (0.25 s: host seeks are sample-accurate; this tolerates one tick of jitter without
/// mistaking "host still at the old place" for landed).
const SEEK_SETTLE_EPS_SEC: f64 = 0.25;

/// Lifetime of the **playing flag** contributed by prefetch blocks: blocks stop when the host
/// stops, but the last block's flag stays true; without a bound the cursor would drift on at 1x.
const PREFETCH_PLAYING_STALE_MS: u64 = 300;

/// Milliseconds since process start. Freshness judging only; never used for audio timing.
fn now_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // +1: 0 is the "never" sentinel (see `seek_at_ms`); `as_millis()` is 0 in the first
    // millisecond and would make a fresh seek look like "no request".
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

/// **Who provided** a reading. "Position is 0" has four different meanings (host really at 0,
/// never sampled, sample expired, our own seek just requested); only provenance separates them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Provenance {
    /// Host main-thread sample (REAPER `GetPlayPositionEx` / `GetCursorPositionEx`).
    HostSample,
    /// The **realtime** process block of some instance (Capture / ordinary VST3 insert).
    RealtimeBlock,
    /// Our own seek request is not yet confirmed by the host (see `SeekIntent`).
    SeekIntent,
    CaptureBlock,
    OfflineBlock,
    PreviewBlock,
    Stale,
}

impl Provenance {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Provenance::HostSample => "host",
            Provenance::RealtimeBlock => "block",
            Provenance::SeekIntent => "seek",
            Provenance::CaptureBlock => "capture",
            Provenance::OfflineBlock => "offline",
            Provenance::PreviewBlock => "preview",
            Provenance::Stale => "stale",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct TransportView {
    pub position_sec: f64,
    pub playing: bool,
    pub provenance: Provenance,
    pub age_ms: u32,
    pub seek_pending: bool,
    pub sample_seq: u64,
}

impl TransportView {
    /// Push payload, **same shape as `get_playback_state`** (one frontend reducer, two channels).
    /// It must carry `ok` (the reducer drops payloads without it) and `target` is always `None`:
    /// rendering never moves the host position, so there is no "engine waiting" state
    /// (see `waiting_for_render` in the reducer). See the design notes.
    pub(crate) fn to_json(self, duration_sec: f64, host_authoritative: bool) -> serde_json::Value {
        serde_json::json!({
            "ok": true,
            "is_playing": self.playing,
            "waiting_for_render": false,
            "target": serde_json::Value::Null,
            "base_sec": 0.0,
            "position_sec": self.position_sec,
            "duration_sec": duration_sec,
            "host_authoritative": host_authoritative,
            "position_source": self.provenance.as_str(),
            "transport_source": self.provenance.as_str(),
            "position_age_ms": self.age_ms,
            "seek_pending": self.seek_pending,
            "sample_seq": self.sample_seq,
        })
    }
}

#[derive(Default)]
pub(crate) struct TransportClock {
    position: AtomicU64,
    playing: AtomicBool,
    tempo: AtomicU64,
    /// Time signature numerator/denominator: same source as tempo (VST3 process context), a
    /// read-only **host-authoritative** reading.
    time_sig_numerator: AtomicI32,
    time_sig_denominator: AtomicI32,
    host_pose: AtomicU64,
    host_valid: AtomicBool,
    host_at_ms: AtomicU64,
    /// Block number advanced by the audio thread; only its **difference** judges freshness,
    /// never time.
    audio_serial: AtomicU64,
    host_audio_serial: AtomicU64,
    /// **Last known position** (written by host samples and audio blocks). `Stale` reads this, not
    /// `position`, which only realtime blocks write (an editor instance would leave it at 0).
    last_known: AtomicU64,
    block_seen_at_ms: AtomicU64,
    block_seen_serial: AtomicU64,
    /// Playing flag contributed by prefetch blocks plus its freshness ("block number + reader
    /// stamp"). Prefetch blocks are faithful for the flag but not for position (render progress,
    /// ahead of the playhead), so prefetch gets only this vote.
    prefetch_playing: AtomicBool,
    prefetch_serial: AtomicU64,
    prefetch_seen_serial: AtomicU64,
    prefetch_seen_at_ms: AtomicU64,
    capture_position_bits: AtomicU64,
    capture_playing: AtomicBool,
    capture_offline: AtomicBool,
    capture_preview: AtomicBool,
    capture_epoch: AtomicU64,
    capture_serial: AtomicU64,
    capture_seen_serial: AtomicU64,
    capture_seen_at_ms: AtomicU64,
    /// Position not yet publishable (PendingAbsolute absolute-domain pre-roll). An explicit state
    /// so `read_view_at` stays "frozen at the last position" even when both channels are fresh.
    capture_hold: AtomicBool,
    /// Seek intent: target / request time / playing flag at request / generation.
    seek_target: AtomicU64,
    seek_at_ms: AtomicU64,
    seek_playing: AtomicBool,
    seek_unsettled: AtomicU64,
    /// Host sample failures (diagnostics): revoked authorization, a stale project pointer or an
    /// unpumped host thread all make `sample()` fail; without the count "cursor not moving" and
    /// "never read" look identical in logs.
    sample_failures: AtomicU64,
    seek_epoch: AtomicU32,
    realtime: AtomicU64,
    prefetch: AtomicU64,
    offline: AtomicU64,
    switches: AtomicU64,
    backwards: AtomicU64,
    writer: AtomicU64,
    role: AtomicI32,
    mode: AtomicI32,
    sample: AtomicI64,
    rate: AtomicU64,
    observed_playing: AtomicBool,
    system_time: AtomicI64,
    system_valid: AtomicBool,
    continuous: AtomicI64,
    continuous_valid: AtomicBool,
    stops: AtomicU64,
    playback_stops: AtomicU64,
    editor_stops: AtomicU64,
    stop_writer: AtomicU64,
    stop_role: AtomicI32,
    received: AtomicBool,
    /// Block length (frames) and sample rate declared by the latest block; the lifetime of the
    /// playing flag must follow the **host's own block length** (1024 @48k = 21 ms, 8192 @44.1k
    /// = 186 ms), not a constant.
    last_block_frames: AtomicU32,
    last_block_rate: AtomicU64,
    /// Position reported by the latest `kPlaying == 0` block, and whether it is valid. VEGAS sends
    /// such blocks with bogus positions when stopping, and the criterion is "two consecutive
    /// readings agree", so the previous stopped reading must be remembered.
    parked_bits: AtomicU64,
    parked_valid: AtomicBool,
    sample_seq: AtomicU64,
    duration_sec: AtomicU64,
}

impl TransportClock {
    /// Published by the UI thread: the position the owning project actually hears. The bool takes
    /// the lowest f64 bit (error under 1 ULP, tuple stays atomic).
    pub fn publish_host(&self, position: f64, playing: bool) {
        if !position.is_finite() {
            return;
        }
        // Diagnose only, never modify: record the impossible advance (the only direct evidence of
        // "cursor jumps 1.4 s and back"). Correcting here would hide the cause and alter
        // legal seeks.
        if self.host_valid.load(Ordering::Acquire) {
            let previous = self.host_pose.load(Ordering::Acquire);
            let previous_playing = previous & 1 != 0;
            let previous_position = f64::from_bits(previous & !1);
            let advance = position - previous_position;
            if playing
                && previous_playing
                && advance.is_finite()
                && advance > MAX_PLAUSIBLE_ADVANCE_SEC
            {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "transport.implausible-advance",
                    format_args!(
                        "[transport] implausible host advance: {previous_position:.3}s -> {position:.3}s \
                         (+{advance:.3}s in one sample); the editor will draw it as given"
                    ),
                );
            }
        }
        self.settle_seek(position);
        let audio_serial = self.audio_serial.load(Ordering::Acquire);
        self.host_pose.store(
            (position.to_bits() & !1) | u64::from(playing),
            Ordering::Release,
        );
        self.host_audio_serial
            .store(audio_serial, Ordering::Release);
        self.host_at_ms.store(now_ms(), Ordering::Release);
        self.host_valid.store(true, Ordering::Release);
        self.last_known.store(position.to_bits(), Ordering::Release);
        self.sample_seq.fetch_add(1, Ordering::Release);
    }

    pub fn publish_duration(&self, seconds: f64) {
        if seconds.is_finite() && seconds >= 0. {
            self.duration_sec
                .store(seconds.to_bits(), Ordering::Release);
        }
    }

    pub fn duration(&self) -> f64 {
        f64::from_bits(self.duration_sec.load(Ordering::Acquire))
    }

    pub fn note_sample_failure(&self, reason: &str) {
        let count = self.sample_failures.fetch_add(1, Ordering::Relaxed) + 1;
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "transport.sample-failed",
            format_args!("[transport] host sample failed ({count} total): {reason}"),
        );
    }

    /// Collects atomic diagnostics only; never modifies playback authority or logs; concurrent
    /// snapshots are approximate. Takes the neutral `BlockContext` (host-format independent): the
    /// old VST3-only `ProcessContext` left CLAP without this channel and the cursor did not follow
    /// during playback. Status bits are decoded once in `BlockContext::from_vst3`.
    pub fn observe(
        &self,
        context: &crate::block_context::BlockContext,
        writer: u64,
        role: i32,
        mode: i32,
    ) {
        match mode {
            0 => {
                self.realtime.fetch_add(1, Ordering::Relaxed);
            }
            1 => {
                self.prefetch.fetch_add(1, Ordering::Relaxed);
            }
            2 => {
                self.offline.fetch_add(1, Ordering::Relaxed);
            }
            _ => return,
        }
        if !context.sample_rate.is_finite() || context.sample_rate <= 0. {
            return;
        }
        let old_writer = self.writer.swap(writer, Ordering::Relaxed);
        if old_writer != 0 && old_writer != writer {
            self.switches.fetch_add(1, Ordering::Relaxed);
        }
        let old_sample = self
            .sample
            .swap(context.project_time_samples, Ordering::Relaxed);
        let old_rate = self
            .rate
            .swap(context.sample_rate.to_bits(), Ordering::Relaxed);
        let playing = context.playing;
        let old_playing = self.observed_playing.swap(playing, Ordering::Relaxed);
        if playing
            && old_playing
            && old_rate == context.sample_rate.to_bits()
            && context.project_time_samples < old_sample
        {
            self.backwards.fetch_add(1, Ordering::Relaxed);
        }
        self.role.store(role, Ordering::Relaxed);
        self.mode.store(mode, Ordering::Relaxed);
        self.system_valid
            .store(context.system_time.is_some(), Ordering::Relaxed);
        self.system_time
            .store(context.system_time.unwrap_or(0), Ordering::Relaxed);
        self.continuous_valid
            .store(context.continuous.is_some(), Ordering::Relaxed);
        self.continuous
            .store(context.continuous.unwrap_or(0), Ordering::Relaxed);
    }

    /// Records the **playing flag** from a prefetch block; the position is **never** written by it
    /// (prefetch position is render progress, ~1~1.5 s ahead, but its `kPlaying` shares the
    /// realtime source: the one vote the editor instance lacked).
    pub fn observe_prefetch_playing(&self, playing: bool) {
        self.prefetch_playing.store(playing, Ordering::Release);
        self.prefetch_serial.fetch_add(1, Ordering::Release);
    }

    /// Publishes the locally valid position of a Capture / offline pass block. It must enter the
    /// TransportClock: with Event FX the host `kPlaying` is often 0 while capture still advances,
    /// and without it the frontend would read only the 5 Hz capture snapshot (stuttering cursor).
    pub fn publish_capture_block(
        &self,
        position_sec: f64,
        playing: bool,
        offline: bool,
        preview: bool,
        epoch: u64,
    ) {
        if !position_sec.is_finite() {
            return;
        }
        self.capture_hold.store(false, Ordering::Release);
        // Capture position is also a "known position": after hold/stop the fallback to last_known
        // must stay on the local timeline, not jump back to the host pre-roll (60 s).
        self.last_known
            .store(position_sec.to_bits(), Ordering::Release);
        self.capture_position_bits
            .store(position_sec.to_bits(), Ordering::Release);
        self.capture_playing.store(playing, Ordering::Release);
        self.capture_offline.store(offline, Ordering::Release);
        self.capture_preview.store(preview, Ordering::Release);
        self.capture_epoch.store(epoch, Ordering::Release);
        self.capture_serial.fetch_add(1, Ordering::Release);
        self.sample_seq.fetch_add(1, Ordering::Release);
    }

    /// Position not publishable yet: freezes the UI at the last known position until the domain
    /// resolves. Not "skip updating": the host sample channel still writes host_pose, so hold must
    /// short-circuit both channels on the read side.
    pub fn hold_capture(&self) {
        self.capture_hold.store(true, Ordering::Release);
        self.playing.store(false, Ordering::Release);
        self.capture_playing.store(false, Ordering::Release);
        self.capture_serial.fetch_add(1, Ordering::Release);
        self.sample_seq.fetch_add(1, Ordering::Release);
    }

    pub fn clear_capture(&self) {
        self.capture_hold.store(false, Ordering::Release);
        self.capture_playing.store(false, Ordering::Release);
        self.capture_offline.store(false, Ordering::Release);
        self.capture_preview.store(false, Ordering::Release);
        self.capture_serial.fetch_add(1, Ordering::Release);
        self.sample_seq.fetch_add(1, Ordering::Release);
    }

    fn capture_playing_at(&self, now: u64) -> bool {
        if !self.capture_playing.load(Ordering::Acquire) {
            return false;
        }
        // Offline blocks can be long (6 s) and must not use the realtime TTL; the pass ends via
        // `clear_capture`.
        if self.capture_offline.load(Ordering::Acquire) {
            return true;
        }
        let serial = self.capture_serial.load(Ordering::Acquire);
        let seen = self.capture_seen_serial.load(Ordering::Acquire);
        if serial != seen {
            self.capture_seen_serial.store(serial, Ordering::Release);
            self.capture_seen_at_ms.store(now, Ordering::Release);
            return true;
        }
        let at = self.capture_seen_at_ms.load(Ordering::Acquire);
        at != 0 && now.saturating_sub(at) <= u64::from(self.block_playing_ttl_ms())
    }

    fn capture_view_at(&self, now: u64, sample_seq: u64) -> Option<TransportView> {
        if !self.capture_playing_at(now) {
            return None;
        }
        let offline = self.capture_offline.load(Ordering::Acquire);
        let preview = self.capture_preview.load(Ordering::Acquire);
        let position = f64::from_bits(self.capture_position_bits.load(Ordering::Acquire));
        if !position.is_finite() {
            return None;
        }
        Some(TransportView {
            position_sec: position,
            playing: true,
            provenance: if preview {
                Provenance::PreviewBlock
            } else if offline {
                Provenance::OfflineBlock
            } else {
                Provenance::CaptureBlock
            },
            age_ms: 0,
            seek_pending: false,
            sample_seq,
        })
    }

    pub fn observe_stop(&self, writer: u64, role: i32) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        match role {
            1 => {
                self.playback_stops.fetch_add(1, Ordering::Relaxed);
            }
            2 => {
                self.editor_stops.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        self.stop_writer.store(writer, Ordering::Relaxed);
        self.stop_role.store(role, Ordering::Relaxed);
    }

    /// Requests the host to move the playhead to `target_sec`; until the host confirms, the
    /// reading stays there. The optimistic value lives in the authority because landing is a
    /// **host** fact only this layer can observe, so the frontend just copies the reading.
    pub fn request_seek(&self, target_sec: f64) {
        if !target_sec.is_finite() {
            return;
        }
        // Snapshot the playing flag at request time: a seek while stopped must not run the cursor.
        self.seek_playing
            .store(self.current_playing(), Ordering::Release);
        self.seek_target
            .store(target_sec.to_bits(), Ordering::Release);
        self.seek_at_ms.store(now_ms(), Ordering::Release);
        self.seek_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn settle_seek(&self, observed_sec: f64) {
        let at = self.seek_at_ms.load(Ordering::Acquire);
        if at == 0 || !observed_sec.is_finite() {
            return;
        }
        let target = f64::from_bits(self.seek_target.load(Ordering::Acquire));
        if (observed_sec - target).abs() <= SEEK_SETTLE_EPS_SEC {
            let _ = self
                .seek_at_ms
                .compare_exchange(at, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    fn current_playing(&self) -> bool {
        let now = now_ms();
        let host_fresh = self.host_is_fresh_at(now);
        let host_playing = host_fresh && (self.host_pose.load(Ordering::Acquire) & 1 != 0);
        host_playing
            || self.playing.load(Ordering::Acquire)
            || self.prefetch_playing_at(now)
            || self.capture_playing_at(now)
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        let view = self.read_view();
        serde_json::json!({"realtime_callbacks":self.realtime.load(Ordering::Relaxed),
            "host_position_authority":self.host_valid.load(Ordering::Acquire),
            "host_reading_fresh":self.host_is_fresh_at(now_ms()),
            "audio_serial":self.audio_serial.load(Ordering::Acquire),
            "position_source":view.provenance.as_str(),
            "position_age_ms":view.age_ms,
            "seek_pending":view.seek_pending,
            "seek_epoch":self.seek_epoch.load(Ordering::Relaxed),
            "seek_unsettled":self.seek_unsettled.load(Ordering::Relaxed),
            "sample_failures":self.sample_failures.load(Ordering::Relaxed),
            "prefetch_playing":self.prefetch_playing.load(Ordering::Acquire),
            "capture_playing":self.capture_playing.load(Ordering::Acquire),
            "capture_offline":self.capture_offline.load(Ordering::Acquire),
            "capture_preview":self.capture_preview.load(Ordering::Acquire),
            "capture_epoch":self.capture_epoch.load(Ordering::Acquire),
            "capture_position_sec":f64::from_bits(self.capture_position_bits.load(Ordering::Acquire)),
            "capture_callbacks":self.capture_serial.load(Ordering::Acquire),
            "prefetch_callbacks":self.prefetch.load(Ordering::Relaxed),"offline_callbacks":self.offline.load(Ordering::Relaxed),
            "writer_switches":self.switches.load(Ordering::Relaxed),"backwards_while_playing":self.backwards.load(Ordering::Relaxed),
            "last_writer":self.writer.load(Ordering::Relaxed),"last_role":self.role.load(Ordering::Relaxed),
            "last_mode":self.mode.load(Ordering::Relaxed),"last_project_samples":self.sample.load(Ordering::Relaxed),
            "last_sample_rate":f64::from_bits(self.rate.load(Ordering::Relaxed)),"last_playing":self.observed_playing.load(Ordering::Relaxed),
            "system_time":self.system_time.load(Ordering::Relaxed),"system_time_valid":self.system_valid.load(Ordering::Relaxed),
            "time_sig_numerator":self.time_sig_numerator.load(Ordering::Relaxed),"time_sig_denominator":self.time_sig_denominator.load(Ordering::Relaxed),
            "continuous_samples":self.continuous.load(Ordering::Relaxed),"continuous_valid":self.continuous_valid.load(Ordering::Relaxed),
            "processing_stops":self.stops.load(Ordering::Relaxed),"playback_stops":self.playback_stops.load(Ordering::Relaxed),
            "editor_stops":self.editor_stops.load(Ordering::Relaxed),"last_stop_writer":self.stop_writer.load(Ordering::Relaxed),
            "last_stop_role":self.stop_role.load(Ordering::Relaxed)})
    }

    pub fn note_block_length(&self, frames: usize, rate: f64) {
        if rate.is_finite() && rate > 0. {
            self.last_block_rate
                .store(rate.to_bits(), Ordering::Release);
            self.last_block_frames
                .store(u32::try_from(frames).unwrap_or(u32::MAX), Ordering::Release);
        }
    }

    /// Lifetime of the playing flag: 4x the block length, clamped to `[200 ms, 1000 ms]` (1024 @48k
    /// -> 200 ms floor; 8192 @44.1k -> 744 ms). The floor absorbs scheduling jitter; the ceiling
    /// is defensive since only realtime blocks write here.
    fn block_playing_ttl_ms(&self) -> u32 {
        let frames = u64::from(self.last_block_frames.load(Ordering::Acquire));
        let rate = f64::from_bits(self.last_block_rate.load(Ordering::Acquire));
        let block_ms = if rate > 0. && frames > 0 {
            (frames as f64 * 1000. / rate).round() as u64
        } else {
            0
        };
        block_ms.saturating_mul(4).clamp(200, 1000) as u32
    }

    /// Whether the position of a `kPlaying == 0` block may move the cursor. VEGAS sends bogus
    /// positions when stopping (see the design notes), so legal ones must agree on **two
    /// consecutive readings** (staying put, or a user seek); no host-specific constant needed.
    fn parked_position_is_plausible(&self, seconds: f64) -> bool {
        let last = f64::from_bits(self.last_known.load(Ordering::Acquire));
        let same_as_last = (seconds - last).abs() <= MAX_PLAUSIBLE_ADVANCE_SEC;
        let same_as_parked = self.parked_valid.load(Ordering::Acquire)
            && (seconds - f64::from_bits(self.parked_bits.load(Ordering::Acquire))).abs() <= 1e-6;
        same_as_last || same_as_parked
    }

    /// Writes one block of host time facts into the playback authority; `project_time_samples`
    /// needs no music-time validity bit. Neutral input, like [`Self::observe`]: both formats
    /// write this entry so the cursor follows in both.
    pub fn update(&self, context: &crate::block_context::BlockContext) {
        if context.sample_rate.is_finite() && context.sample_rate > 0. {
            let seconds = context.project_time_samples as f64 / context.sample_rate;
            self.settle_seek(seconds);
            let first_reading = !self.received.swap(true, Ordering::AcqRel);
            self.audio_serial.fetch_add(1, Ordering::Release);
            self.sample_seq.fetch_add(1, Ordering::Release);
            let playing = context.playing;
            // Trust domain: `kPlaying == 1` blocks need no criterion (real transport
            // position, legal seeks included); `kPlaying == 0` blocks must explain "why here".
            //
            // The first reading is adopted unconditionally: it is the reference point; otherwise
            // "host parked somewhere, plugin just loaded" would drop the real position as bogus.
            if playing || first_reading || self.parked_position_is_plausible(seconds) {
                self.position.store(seconds.to_bits(), Ordering::Release);
                self.last_known.store(seconds.to_bits(), Ordering::Release);
            }
            if playing {
                self.parked_valid.store(false, Ordering::Release);
            } else {
                self.parked_bits.store(seconds.to_bits(), Ordering::Release);
                self.parked_valid.store(true, Ordering::Release);
            }
            self.playing.store(playing, Ordering::Release);
            // Unusable fields must not overwrite the last valid BPM: `BlockContext` gives values
            // only when valid.
            if let Some(tempo) = context
                .tempo
                .filter(|tempo| tempo.is_finite() && *tempo > 0.)
            {
                self.tempo.store(tempo.to_bits(), Ordering::Release);
            }
            // Same rule as tempo: a block without a time signature does not mean 0/0.
            if let Some((numerator, denominator)) = context
                .time_signature
                .filter(|(numerator, denominator)| *numerator > 0 && *denominator > 0)
            {
                self.time_sig_numerator.store(numerator, Ordering::Release);
                self.time_sig_denominator
                    .store(denominator, Ordering::Release);
            }
        }
    }

    pub fn stopped(&self) {
        // Single instance stopped: clear only this instance's audio-block vote; the host sample
        // belongs to the **host transport** and other instances may still play.
        self.playing.store(false, Ordering::Release);
    }

    pub fn freeze_transport(&self) {
        self.stopped();
        self.prefetch_playing.store(false, Ordering::Release);
        let pose = self.host_pose.load(Ordering::Acquire);
        if pose & 1 != 0 {
            self.host_pose.store(pose & !1, Ordering::Release);
        }
        self.sample_seq.fetch_add(1, Ordering::Release);
    }

    pub fn tempo(&self) -> Option<f64> {
        let value = f64::from_bits(self.tempo.load(Ordering::Acquire));
        (value > 0. && value.is_finite()).then_some(value)
    }

    /// Returns `None` without a valid host time signature. `Option` rather than a default 4/4:
    /// "host did not tell us" keeps the last reading, "host says 4/4" must show 4/4.
    pub fn time_signature(&self) -> Option<(i32, i32)> {
        let numerator = self.time_sig_numerator.load(Ordering::Acquire);
        let denominator = self.time_sig_denominator.load(Ordering::Acquire);
        (numerator > 0 && denominator > 0).then_some((numerator, denominator))
    }

    /// Whether any host process context has **ever been received**. `read()` returns (0.0, false)
    /// both for "host at 0 s, stopped" and "never sent a context", but only the former may feed
    /// the yield decision; confusing them makes the probe misjudge and wait a whole probe window.
    pub fn has_reading(&self) -> bool {
        self.host_valid.load(Ordering::Acquire) || self.received.load(Ordering::Acquire)
    }

    /// Whether the host reading is still **fresh** (both criteria must hold, see the two
    /// constants). Not "ever read": `host_valid` is a set-only latch, which as authority would
    /// pin the audio thread's live reading forever.
    fn host_is_fresh_at(&self, now: u64) -> bool {
        if !self.host_valid.load(Ordering::Acquire) {
            return false;
        }
        let at = self.host_at_ms.load(Ordering::Acquire);
        if now.saturating_sub(at) > HOST_READING_STALE_MS {
            return false;
        }
        let blocks = self
            .audio_serial
            .load(Ordering::Acquire)
            .saturating_sub(self.host_audio_serial.load(Ordering::Acquire));
        blocks <= HOST_STALE_BLOCKS
    }

    fn prefetch_playing_at(&self, now: u64) -> bool {
        if !self.prefetch_playing.load(Ordering::Acquire) {
            return false;
        }
        let serial = self.prefetch_serial.load(Ordering::Acquire);
        let seen = self.prefetch_seen_serial.load(Ordering::Acquire);
        if serial != seen {
            self.prefetch_seen_serial.store(serial, Ordering::Release);
            self.prefetch_seen_at_ms.store(now, Ordering::Release);
            return true;
        }
        let at = self.prefetch_seen_at_ms.load(Ordering::Acquire);
        at != 0 && now.saturating_sub(at) <= PREFETCH_PLAYING_STALE_MS
    }

    fn block_age_ms(&self, now: u64) -> u32 {
        let serial = self.audio_serial.load(Ordering::Acquire);
        let seen = self.block_seen_serial.load(Ordering::Acquire);
        if serial != seen {
            self.block_seen_serial.store(serial, Ordering::Release);
            self.block_seen_at_ms.store(now, Ordering::Release);
            return 0;
        }
        let at = self.block_seen_at_ms.load(Ordering::Acquire);
        if at == 0 {
            return u32::MAX;
        }
        now.saturating_sub(at).min(u32::MAX as u64) as u32
    }

    fn pending_seek_view(&self, now: u64) -> Option<TransportView> {
        let at = self.seek_at_ms.load(Ordering::Acquire);
        if at == 0 {
            return None;
        }
        if now.saturating_sub(at) < SEEK_TTL_MS {
            return Some(TransportView {
                position_sec: f64::from_bits(self.seek_target.load(Ordering::Acquire)),
                playing: self.seek_playing.load(Ordering::Acquire),
                provenance: Provenance::SeekIntent,
                age_ms: now.saturating_sub(at).min(u32::MAX as u64) as u32,
                seek_pending: true,
                sample_seq: 0,
            });
        }
        if self
            .seek_at_ms
            .compare_exchange(at, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.seek_unsettled.fetch_add(1, Ordering::Relaxed);
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "transport.seek-unsettled",
                format_args!(
                    "[transport] the host never reported the requested position within {SEEK_TTL_MS} ms; the cursor returns to the last observed position"
                ),
            );
        }
        None
    }

    pub(crate) fn read_view_at(&self, now: u64) -> TransportView {
        let sample_seq = self.sample_seq.load(Ordering::Acquire);
        if self.capture_hold.load(Ordering::Acquire) {
            return TransportView {
                position_sec: f64::from_bits(self.last_known.load(Ordering::Acquire)),
                playing: false,
                provenance: Provenance::Stale,
                age_ms: 0,
                seek_pending: false,
                sample_seq,
            };
        }
        if let Some(view) = self.capture_view_at(now, sample_seq) {
            return view;
        }
        if let Some(mut view) = self.pending_seek_view(now) {
            view.sample_seq = sample_seq;
            return view;
        }
        let host_fresh = self.host_is_fresh_at(now);
        // The playing flag needs a lifetime: `kPlaying` is the **last block's** value and a host
        // may stop calling back when it stops (VEGAS does), which would keep the latch true and
        // extrapolate at 1x. A stalled callback is stronger evidence than an unchanged position
        // (legal counter-examples: pre-roll, block quantization): stalled callback => stopped;
        // frozen position but live callbacks => freeze the cursor only.
        let block_age = self.block_age_ms(now);
        let block_playing =
            self.playing.load(Ordering::Acquire) && block_age <= self.block_playing_ttl_ms();
        let prefetch_playing = self.prefetch_playing_at(now);
        if host_fresh {
            let pose = self.host_pose.load(Ordering::Acquire);
            // The playing flag is the **union** of sources, the position comes from the host:
            // "playing" is true if **any** source says so. Not the "freshest" flag: an editor
            // instance processes no audio and its block flag stays false, freezing the cursor
            // while the host plays. Being wrong the other way costs a few milliseconds.
            return TransportView {
                position_sec: f64::from_bits(pose & !1),
                // Prefetch is only a fallback: a fresh host sample saying "stop" is final; a
                // 300 ms leftover prefetch flag must not revive it (see the no-host branch).
                playing: pose & 1 != 0 || block_playing,
                provenance: Provenance::HostSample,
                age_ms: now
                    .saturating_sub(self.host_at_ms.load(Ordering::Acquire))
                    .min(u32::MAX as u64) as u32,
                seek_pending: false,
                sample_seq,
            };
        }
        let serial = self.audio_serial.load(Ordering::Acquire);
        if serial > 0 {
            // Playing flag expired => this tier is really `Stale`: the position may keep the last
            // known value, but "playing" no longer holds, and the provenance degrades honestly.
            let stale = block_age > self.block_playing_ttl_ms();
            return TransportView {
                position_sec: f64::from_bits(self.position.load(Ordering::Acquire)),
                playing: block_playing,
                provenance: if stale {
                    Provenance::Stale
                } else {
                    Provenance::RealtimeBlock
                },
                age_ms: block_age,
                seek_pending: false,
                sample_seq,
            };
        }
        // `Stale` is now reachable: with a lifetime on the playing flag, "blocks exist but have
        // stopped" is its own tier: the position may stay (last known), the flag must be false.
        TransportView {
            position_sec: f64::from_bits(self.last_known.load(Ordering::Acquire)),
            playing: prefetch_playing,
            provenance: Provenance::Stale,
            age_ms: u32::MAX,
            seek_pending: false,
            sample_seq,
        }
    }

    pub fn read_view(&self) -> TransportView {
        self.read_view_at(now_ms())
    }

    pub fn read(&self) -> (f64, bool) {
        let view = self.read_view();
        (view.position_sec, view.playing)
    }
}

#[cfg(test)]
mod tests;
