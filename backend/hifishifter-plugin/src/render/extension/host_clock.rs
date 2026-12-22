//! HostClock: maps the raw `ProcessContext` position onto the single plug-in local timeline.
//! Pure state machine (no host, no locks, no allocation), so it is audio-thread safe.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/host_clock.md

use hifishifter_capture::transport::SessionPhase;

/// Coordinate domain of the raw host reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum RawDomain {
    /// Absolute project position.
    #[default]
    Absolute,
    /// Position relative to the event.
    Relative,
}

/// The host coordinate domain currently in effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ClockDomain {
    /// Not enough evidence yet.
    #[default]
    Unknown,
    /// Authoritative block received but Project vs Event cannot be told apart yet. Means
    /// "capture may write by raw, but the position is not publishable" (VEGAS Event FX sends an
    /// absolute-domain pre-roll with `kPlaying = 0` first; see the design notes).
    PendingAbsolute,
    /// Track FX / plain insert: absolute project position.
    Project,
    /// Event FX: event coordinate domain; `origin` is the event's absolute start in the project.
    Event { origin: i64, raw_domain: RawDomain },
}

impl ClockDomain {
    pub(crate) fn is_event(self) -> bool {
        matches!(self, Self::Event { .. })
    }

    /// This domain's raw -> local offset (0 for Project/Pending, -origin for Event absolute).
    pub(crate) fn local_offset(self) -> i64 {
        offset_for(self)
    }

    /// Stable encoding (diagnostics and atomic storage only). Append-only, never renumber.
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Project => 1,
            Self::Event {
                raw_domain: RawDomain::Absolute,
                ..
            } => 2,
            Self::Event {
                raw_domain: RawDomain::Relative,
                ..
            } => 3,
            Self::PendingAbsolute => 4,
        }
    }
}

/// Audio boundary continuity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Continuity {
    #[default]
    Unknown,
    Continuous,
    Discontinuous,
}

impl Continuity {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Continuous => 1,
            Self::Discontinuous => 2,
        }
    }

    pub(crate) fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Continuous,
            2 => Self::Discontinuous,
            _ => Self::Unknown,
        }
    }
}

/// Domain-switch observation window: only guess within the first 2 s of a transport session.
pub(crate) const DOMAIN_SWITCH_WINDOW_SEC: f64 = 2.0;

/// Minimum domain-switch magnitude: under half a second is block-edge / bookkeeping error.
pub(crate) const DOMAIN_SWITCH_MIN_SEC: f64 = 0.5;

/// Tolerance for treating readings of the same audio in two domains as one local position.
pub(crate) const MAX_MAPPING_ERROR_SEC: f64 = 0.25;

/// Maximum time (s) `PendingAbsolute` is kept. Bounded because staying there blocks position
/// publishing forever: VEGAS pre-roll ends within 1 s, and without `kPlaying` after 2 s it is a
/// real project-domain stop and must resolve to Project.
pub(crate) const DOMAIN_PROBE_SEC: f64 = 2.0;

/// A `projectTimeMusic` retreat beyond this many beats means the reading changed ruler. One beat
/// separates a domain switch (field: `24414.06` -> relative `1.50`) from block quantization;
/// normal in-domain progress only moves forward.
pub(crate) const MUSIC_DROP_BEATS: f64 = 1.0;

/// Music-time error (beats) `origin_valid` tolerates. 4 beats (2 s @120 BPM) absorb host block
/// quantization and tempo mapping yet stay far below the project-level vs event-level music time
/// gap (field: `28635` vs `1.5`).
pub(crate) const MUSIC_VALID_TOLERANCE_BEATS: f64 = 4.0;

/// Pure state of one local timeline.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClockState {
    pub(crate) domain: ClockDomain,
    /// Instance-level fact: the event's absolute start in the project. Kept across epochs.
    pub(crate) event_origin: Option<i64>,
    /// Raw position of this take's first authoritative block. Kept across blocks, cleared by
    /// the capture side at `start()`.
    pub(crate) capture_origin_raw: Option<i64>,
    /// Raw position of the first block of this transport session.
    pub(crate) session_first_raw: Option<i64>,
    /// First-block raw of `PendingAbsolute` and the same block's `projectTimeMusic`.
    pub(crate) pending_raw: i64,
    pub(crate) pending_music: Option<f64>,
    /// Previous block's `projectTimeMusic` (only to detect a "changed ruler").
    pub(crate) last_music: Option<f64>,
    /// Largest local end seen inside the event (candidate scoring only).
    pub(crate) event_max_local: i64,
    pub(crate) last_raw: i64,
    pub(crate) last_local_end: i64,
    pub(crate) last_frames: u32,
    pub(crate) session_frames: u64,
    pub(crate) last_continuity: Continuity,
    pub(crate) provisional: bool,
    pub(crate) last_playing: bool,
    pub(crate) start_window_open: bool,
}

impl Default for ClockState {
    fn default() -> Self {
        Self {
            domain: ClockDomain::Unknown,
            event_origin: None,
            capture_origin_raw: None,
            session_first_raw: None,
            pending_raw: 0,
            pending_music: None,
            last_music: None,
            event_max_local: 0,
            last_raw: 0,
            last_local_end: 0,
            last_frames: 0,
            session_frames: 0,
            last_continuity: Continuity::Unknown,
            provisional: true,
            last_playing: false,
            start_window_open: false,
        }
    }
}

/// Host facts seen by this block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClockInput {
    pub(crate) raw_start: i64,
    pub(crate) frames: usize,
    pub(crate) rate: f64,
    pub(crate) playing: bool,
    pub(crate) playing_rising: bool,
    pub(crate) recording_rising: bool,
    pub(crate) cycle_active: bool,
    pub(crate) cycle_wrap: bool,
    pub(crate) continuity: Continuity,
    pub(crate) had_previous: bool,
    /// Transport phase before this block was processed.
    pub(crate) session_phase: SessionPhase,
    /// Frames this session had received before this block.
    pub(crate) session_frames: u64,
    /// Whether TransportSession judged this block a new epoch.
    pub(crate) session_new_epoch: bool,
    pub(crate) capture_origin_raw: Option<i64>,
    pub(crate) persisted_event_origin: Option<i64>,
    pub(crate) music: Option<f64>,
    pub(crate) tempo: Option<f64>,
    /// Instance is armed (Capture waits for host playback). Supplied by the caller: `HostClock`
    /// takes no capture lock.
    pub(crate) capture_armed: bool,
    /// This block is the first of this playback (first block / rising edge).
    pub(crate) transport_start: bool,
}

/// Clock verdict for this block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClockDecision {
    /// Local position this block should land at (R2: the previous block's end; the caller may
    /// correct with continuous/music).
    pub(crate) local_start: i64,
    pub(crate) domain: ClockDomain,
    /// The coordinate domain changed (not necessarily a seek).
    pub(crate) switched: bool,
    /// Frames to shift the whole take by; 0 = no shift.
    pub(crate) rebase_frames: i64,
    /// Discontinuous prefix before that local position to drop after a domain switch (0 = none).
    pub(crate) prune_before: i64,
    /// A real seek (not a domain switch).
    pub(crate) seek: bool,
    pub(crate) timebase_offset: i64,
    pub(crate) event_origin: Option<i64>,
    /// The block position may be published to the UI / output arbitration.
    pub(crate) position_trusted: bool,
    /// Block position is not published for now (true during `PendingAbsolute`).
    pub(crate) publish_deferred: bool,
    #[allow(dead_code)]
    pub(crate) provisional: bool,
}

fn offset_for(domain: ClockDomain) -> i64 {
    match domain {
        ClockDomain::Event {
            origin,
            raw_domain: RawDomain::Absolute,
        } => -origin,
        _ => 0,
    }
}

fn local_for_raw(domain: ClockDomain, raw: i64) -> i64 {
    raw.saturating_add(offset_for(domain))
}

fn sane_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        48_000.0
    }
}

fn frames_for(rate: f64, seconds: f64) -> i64 {
    (sane_rate(rate) * seconds).round().max(1.0) as i64
}

/// Whether `projectTimeMusic` made a "changed ruler" retreat.
pub(crate) fn music_dropped(before: Option<f64>, now: Option<f64>) -> bool {
    before
        .zip(now)
        .is_some_and(|(before, now)| before - now > MUSIC_DROP_BEATS)
}

/// Whether the event origin is consistent with this block's host reading. Validation is needed
/// because `eventOriginSamples` is copied with component state to another Event, and a stale
/// `origin = 0` with project-level `projectTimeMusic` would pull the whole take to project 0.
/// Both reading forms are accepted: absolute (`raw >= origin`, predicted beats from
/// `(raw - origin) / rate * tempo / 60`) and relative (`raw < origin`, beats from `raw`).
pub(crate) fn origin_valid(
    origin: i64,
    raw: i64,
    music: Option<f64>,
    tempo: Option<f64>,
    rate: f64,
) -> bool {
    if origin < 0 {
        return false;
    }
    let (Some(music), Some(tempo)) = (music, tempo) else {
        return true;
    };
    let rate = sane_rate(rate);
    if !(tempo.is_finite() && tempo > 0.0) {
        return true;
    }
    let local = if raw >= origin {
        raw.saturating_sub(origin)
    } else {
        raw
    };
    let expected = local as f64 / rate * tempo / 60.0;
    if (expected - music).abs() > MUSIC_VALID_TOLERANCE_BEATS {
        return false;
    }
    // Project-level music time far exceeds in-event beats: reject a stale origin by "an order
    // of magnitude above expected", not a fixed seconds cap (very long Events stay legal).
    if music > expected + 1000.0 && music > 1000.0 {
        return false;
    }
    true
}

/// Picks the event origin for an "absolute -> relative" switch. `previous_end - raw` is not used
/// (pre-roll and body may be discontinuous, leaving a false hole). Evidence is either
/// (1) `capture_origin_raw`, the raw of the take's first authoritative (pre-roll) block, which
/// VEGAS reports as the Event start, trusted on a music-time retreat; or (2) without a retreat,
/// the pre-roll reports the host cursor, so origin = cursor - in-event offset.
pub(crate) fn choose_origin(
    pending_raw: i64,
    capture_origin: Option<i64>,
    relative_raw: i64,
    music_before: Option<f64>,
    music_now: Option<f64>,
) -> i64 {
    let dropped = music_dropped(music_before, music_now);
    if let Some(origin) = capture_origin {
        if dropped {
            return origin;
        }
        if origin >= relative_raw {
            return origin.saturating_sub(relative_raw);
        }
        return origin;
    }
    if dropped {
        return pending_raw;
    }
    pending_raw.saturating_sub(relative_raw).max(0)
}

impl ClockState {
    #[allow(clippy::too_many_arguments)]
    fn decision(
        &self,
        local_start: i64,
        switched: bool,
        rebase_frames: i64,
        seek: bool,
        prune_before: i64,
        position_trusted: bool,
        publish_deferred: bool,
    ) -> ClockDecision {
        ClockDecision {
            local_start,
            domain: self.domain,
            switched,
            rebase_frames,
            prune_before,
            seek,
            timebase_offset: offset_for(self.domain),
            event_origin: self.event_origin,
            position_trusted,
            publish_deferred,
            provisional: self.provisional,
        }
    }

    /// Advances one step. Pure: only mutates `self`, touches no external state.
    pub(crate) fn observe(&mut self, input: ClockInput) -> ClockDecision {
        let rate = sane_rate(input.rate);
        let frames = input.frames as i64;
        let had = input.had_previous;
        let raw = input.raw_start;

        // New take: the capture side supplied a new origin (or explicitly cleared it).
        if input.session_new_epoch {
            self.capture_origin_raw = input.capture_origin_raw;
            self.session_first_raw = Some(raw);
        } else {
            if input.capture_origin_raw.is_some() {
                self.capture_origin_raw = input.capture_origin_raw;
            }
            if self.session_first_raw.is_none() {
                self.session_first_raw = Some(raw);
            }
        }
        if self.event_origin.is_none() {
            self.event_origin = input.persisted_event_origin;
        }
        // A stale origin must be invalidated here: copy/paste of Event FX carries the previous
        // event's origin, and if it always won the take would be pulled to project 0.
        if let Some(origin) = self.event_origin {
            if !origin_valid(origin, raw, input.music, input.tempo, rate) {
                self.event_origin = None;
                if self.domain.is_event() {
                    self.domain = ClockDomain::Unknown;
                }
            }
        }

        let previous_local_end = self.last_local_end;
        let delta = raw.saturating_sub(previous_local_end);
        let min_frames = frames_for(rate, DOMAIN_SWITCH_MIN_SEC);
        let window_frames = frames_for(rate, DOMAIN_SWITCH_WINDOW_SEC).max(1) as u64;
        let probe_frames = frames_for(rate, DOMAIN_PROBE_SEC).max(1) as u64;
        let max_error = frames_for(rate, MAX_MAPPING_ERROR_SEC);
        let session_in_window = input.session_frames <= window_frames;
        let continuous = input.continuity != Continuity::Discontinuous;
        let same_session_edge = (input.playing_rising || input.recording_rising)
            && !input.session_new_epoch
            && input.session_phase == SessionPhase::Starting;
        let music_drop = music_dropped(self.last_music, input.music);

        // 1. First block of this session.
        if !had {
            if let Some(origin) = self.event_origin {
                let (domain, local) = self.resolve_first_block(raw, origin, &input, rate);
                self.domain = domain;
                self.provisional = false;
                let decision = self.decision(local, true, 0, false, 0, true, false);
                self.commit(
                    local,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
            // PendingAbsolute: armed, not playing, first block absolute: either a Track pre-roll
            // (same domain, continuous) or an Event pre-roll (the next block falls back to the
            // event-relative domain). The position is written by raw as usual but not published.
            if input.capture_armed && !input.playing && input.transport_start {
                self.domain = ClockDomain::PendingAbsolute;
                self.pending_raw = raw;
                self.pending_music = input.music;
                self.provisional = true;
                let decision = self.decision(raw, false, 0, false, 0, false, true);
                self.commit(
                    raw,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
            self.domain = ClockDomain::Project;
            self.provisional = false;
            let decision = self.decision(raw, false, 0, false, 0, true, false);
            self.commit(
                raw,
                raw,
                frames,
                input.continuity,
                input.session_frames,
                input.music,
            );
            return decision;
        }

        // 2. Resolve PendingAbsolute: retreat => Event; keep going absolute => Project; still
        //    parked => keep waiting.
        if self.domain == ClockDomain::PendingAbsolute {
            let rewound = delta <= -min_frames;
            let evidence = music_drop || same_session_edge || self.capture_origin_raw.is_some();
            if input.playing && rewound && !input.cycle_active && evidence {
                let origin = choose_origin(
                    self.pending_raw,
                    self.capture_origin_raw,
                    raw,
                    self.pending_music,
                    input.music,
                );
                // The origin may exceed the relative reading (the origin is absolute, raw is an
                // in-event offset); it only must not be later than the pre-roll block (else it
                // is another event).
                if origin >= 0 && origin <= self.pending_raw.saturating_add(max_error) {
                    self.domain = ClockDomain::Event {
                        origin,
                        raw_domain: RawDomain::Relative,
                    };
                    self.event_origin = Some(origin);
                    self.event_max_local = 0;
                    self.provisional = false;
                    let decision = self.decision(raw, true, -origin, false, raw, true, false);
                    self.commit(
                        raw,
                        raw,
                        frames,
                        input.continuity,
                        input.session_frames,
                        input.music,
                    );
                    return decision;
                }
            }
            if input.playing {
                self.domain = ClockDomain::Project;
                self.provisional = false;
                // switched=false: PendingAbsolute is an unconfirmed project domain, not another
                // ruler; resolving it to Project on the kPlaying rise is probe convergence, not a
                // domain switch. switched=true would kill stream-level resync, and the ~5.3k-frame
                // bookkeeping gap in the VEGAS start window would be judged a Gap (take split at
                // tape 32768, hard cut and click). Convergence must keep "the same performance".
                let decision = self.decision(raw, false, 0, false, 0, true, false);
                self.commit(
                    raw,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
            if input.session_frames < probe_frames {
                // R2: when the host pins the position, local position advances from the previous
                // block's end (pre-roll is playback time too).
                let local = if raw == self.last_raw {
                    previous_local_end
                } else {
                    raw
                };
                let decision = self.decision(local, false, 0, false, 0, false, true);
                self.commit(
                    local,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
            // Probe expired: a real project-domain stop (Track parked at the cursor), resolve to
            // Project. switched=false for the same reason as above; no block is written while
            // stopped, and the next real start takes a new epoch, so no seek is masked.
            self.domain = ClockDomain::Project;
            self.provisional = false;
            let decision = self.decision(raw, false, 0, false, 0, true, false);
            self.commit(
                raw,
                raw,
                frames,
                input.continuity,
                input.session_frames,
                input.music,
            );
            return decision;
        }

        // 3. Same event, "absolute -> relative" reading with a continuous local position: the
        //    ruler changed, the local position must not move (VEGAS starting mid-event reports
        //    absolute first, then relative).
        if let ClockDomain::Event {
            origin,
            raw_domain: RawDomain::Absolute,
        } = self.domain
        {
            if had
                && !input.cycle_active
                && continuous
                && raw < self.last_raw
                && (raw - previous_local_end).abs() <= max_error
            {
                self.domain = ClockDomain::Event {
                    origin,
                    raw_domain: RawDomain::Relative,
                };
                self.provisional = false;
                let decision = self.decision(raw, true, 0, false, 0, true, false);
                self.commit(
                    raw,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
        }

        // 4. Relative -> absolute: continuous with the previous block's end once mapped back.
        if let ClockDomain::Event {
            origin,
            raw_domain: RawDomain::Relative,
        } = self.domain
        {
            if had && !input.cycle_active && continuous && delta > min_frames && session_in_window {
                let mapped = raw.saturating_sub(origin);
                if mapped >= 0 && (mapped - previous_local_end).abs() <= max_error {
                    self.domain = ClockDomain::Event {
                        origin,
                        raw_domain: RawDomain::Absolute,
                    };
                    self.provisional = false;
                    let decision = self.decision(mapped, true, 0, false, 0, true, false);
                    self.commit(
                        mapped,
                        raw,
                        frames,
                        input.continuity,
                        input.session_frames,
                        input.music,
                    );
                    return decision;
                }
            }
        }

        // 5. Project/unknown domain -> event-relative domain: a huge "changed ruler" retreat.
        //    Allowed only with event evidence: a known origin; a kPlaying rising edge in the
        //    same Starting session; or a recorded pre-roll origin plus a music-time retreat
        //    (the VEGAS shape). A plain Track FX seek has none of these.
        let provisional_shape = input.playing
            && self.event_origin.is_none()
            && (self.capture_origin_raw.is_none() || same_session_edge)
            && previous_local_end >= frames_for(rate, 2.0)
            && self.session_first_raw != Some(raw)
            && raw >= 0
            && raw < frames_for(rate, 5.0);
        let event_evidence = self.event_origin.is_some()
            || same_session_edge
            || (self.capture_origin_raw.is_some() && music_drop)
            || provisional_shape;
        if matches!(self.domain, ClockDomain::Unknown | ClockDomain::Project)
            && had
            && !input.cycle_active
            && continuous
            && delta <= -min_frames
            && event_evidence
            && (session_in_window || music_drop)
        {
            let origin = choose_origin(
                previous_local_end,
                self.capture_origin_raw,
                raw,
                self.last_music,
                input.music,
            );
            if origin >= 0 {
                self.domain = ClockDomain::Event {
                    origin,
                    raw_domain: RawDomain::Relative,
                };
                self.event_origin = Some(origin);
                self.event_max_local = 0;
                self.provisional = false;
                let decision = self.decision(raw, true, -origin, false, raw, true, false);
                self.commit(
                    raw,
                    raw,
                    frames,
                    input.continuity,
                    input.session_frames,
                    input.music,
                );
                return decision;
            }
        }

        // 6. Real seek: a position jump without domain-switch evidence.
        let seek = had
            && raw != self.last_raw
            && !input.cycle_active
            && !input.cycle_wrap
            && (delta.unsigned_abs() > max_error as u64)
            && (input.continuity == Continuity::Discontinuous
                || input.session_frames > window_frames);

        let local = if !had {
            local_for_raw(self.domain, raw)
        } else if raw == self.last_raw {
            // R2: the host reported no new position; advance from the previous block's end.
            previous_local_end
        } else {
            local_for_raw(self.domain, raw)
        };
        let decision = self.decision(local, false, 0, seek, 0, true, false);
        self.commit(
            local,
            raw,
            frames,
            input.continuity,
            input.session_frames,
            input.music,
        );
        decision
    }

    /// Candidate resolution for the first block of the session.
    fn resolve_first_block(
        &self,
        raw: i64,
        origin: i64,
        input: &ClockInput,
        rate: f64,
    ) -> (ClockDomain, i64) {
        let absolute = raw.saturating_sub(origin);
        let relative = raw;
        let choose_absolute = if absolute < 0 {
            false
        } else if let (Some(music), Some(tempo)) = (input.music, input.tempo) {
            let local_sec = relative as f64 / rate;
            let absolute_sec = absolute as f64 / rate;
            let expected_beats = |seconds: f64| seconds * tempo / 60.0;
            (expected_beats(absolute_sec) - music).abs()
                <= (expected_beats(local_sec) - music).abs()
        } else if raw < origin {
            false
        } else if self.event_max_local == 0 {
            // Only criterion without history length: raw is already past the event start and
            // reading it as absolute gives a smaller local position. A long event (relative
            // reading > origin) and a mid-event start (absolute reading) look alike here and can
            // only be told apart by projectTimeMusic; without music trust "host reports absolute
            // first".
            absolute < raw
        } else {
            absolute <= self.event_max_local.saturating_add(frames_for(rate, 2.0))
        };
        if choose_absolute {
            (
                ClockDomain::Event {
                    origin,
                    raw_domain: RawDomain::Absolute,
                },
                absolute,
            )
        } else {
            (
                ClockDomain::Event {
                    origin,
                    raw_domain: RawDomain::Relative,
                },
                relative,
            )
        }
    }

    /// Bookkeeping: the next block's "previous end".
    pub(crate) fn commit(
        &mut self,
        local_start: i64,
        raw: i64,
        frames: i64,
        continuity: Continuity,
        session_frames_before: u64,
        music: Option<f64>,
    ) {
        let end = local_start.saturating_add(frames);
        self.last_raw = raw;
        self.last_local_end = end;
        self.last_frames = u32::try_from(frames).unwrap_or(u32::MAX);
        self.session_frames = session_frames_before.saturating_add(frames.max(0) as u64);
        self.last_continuity = continuity;
        self.last_music = music;
        if self.domain.is_event() {
            self.event_max_local = self.event_max_local.max(end);
        }
        if !self.domain.is_event() && self.event_origin.is_none() {
            self.provisional = true;
        }
    }

    /// Position finally used by this block (R2 continuous/music correction may differ).
    pub(crate) fn note_final_local(&mut self, local_start: i64, frames: i64) {
        self.last_local_end = local_start.saturating_add(frames);
        self.last_frames = u32::try_from(frames).unwrap_or(u32::MAX);
        if self.domain.is_event() {
            self.event_max_local = self.event_max_local.max(self.last_local_end);
        }
    }

    /// Enters a confirmed project domain (first authoritative block, no event evidence).
    pub(crate) fn confirm_project(&mut self) {
        if matches!(
            self.domain,
            ClockDomain::Unknown | ClockDomain::PendingAbsolute
        ) {
            self.domain = ClockDomain::Project;
            self.provisional = false;
        }
    }

    /// Session boundary: keeps the instance-level `event_origin`, clears session-level readings.
    pub(crate) fn reset_session(&mut self) {
        self.capture_origin_raw = None;
        self.session_first_raw = None;
        self.pending_raw = 0;
        self.pending_music = None;
        self.last_music = None;
        self.last_raw = 0;
        self.last_local_end = 0;
        self.last_frames = 0;
        self.session_frames = 0;
        self.last_continuity = Continuity::Unknown;
        self.last_playing = false;
        self.start_window_open = false;
        // PendingAbsolute is not an instance-level fact ("this playback is not resolved yet");
        // evidence dies with the session, else the next playback inherits dead unpublishable state.
        if self.domain == ClockDomain::PendingAbsolute {
            self.domain = ClockDomain::Unknown;
        }
        // Domain is kept: the same Event's next playback stays in its domain, Track stays
        // Project; an Event domain needs an origin, else fall back to Unknown.
        if self.domain.is_event() && self.event_origin.is_none() {
            self.domain = ClockDomain::Unknown;
        }
    }
}

#[cfg(test)]
mod tests;
