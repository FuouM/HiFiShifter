//! Transport session (`TransportSession`): the explicit lifecycle of one play, start to stop.
//!
//! Design notes: docs/backend/hifishifter-capture/transport.md

/// Phase of a transport session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SessionPhase {
    #[default]
    Idle,
    /// Blocks arrive but the host `kPlaying` is not set yet; only a bounded start window.
    Starting,
    /// The host is explicitly playing.
    Rolling,
    /// `kPlaying` fell but capture is still armed: may keep recording, position must freeze.
    Paused,
    /// User stopped / offline pass ended.
    Stopped,
    /// Local cursor of an offline pass (driven by `ProcessingPass`; kept for encoding
    /// compatibility).
    OfflineRolling,
}

impl SessionPhase {
    pub fn code(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Starting => 1,
            Self::Rolling => 2,
            Self::Paused => 3,
            Self::Stopped => 4,
            Self::OfflineRolling => 5,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Idle),
            1 => Some(Self::Starting),
            2 => Some(Self::Rolling),
            3 => Some(Self::Paused),
            4 => Some(Self::Stopped),
            5 => Some(Self::OfflineRolling),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn is_advancing(self) -> bool {
        matches!(self, Self::Starting | Self::Rolling | Self::OfflineRolling)
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Rolling => "rolling",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::OfflineRolling => "offline",
        }
    }
}

/// Which kind of timeline the host feeds us (warm-up before start vs a pinned timeline).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FeedKind {
    /// The host reports transport (`kPlaying` / offline) or starts reporting a new position:
    /// follow the host.
    #[default]
    Transport,
    /// The host reports no transport but keeps feeding different audio: a pinned timeline.
    Pinned,
}

impl FeedKind {
    pub fn code(self) -> u8 {
        match self {
            Self::Transport => 0,
            Self::Pinned => 1,
        }
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Pinned,
            _ => Self::Transport,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Pinned => "pinned",
        }
    }
}

/// Sentinel for "first raw reading unknown" (not 0: project 0 is a legal start).
pub const NO_RAW: i64 = i64::MIN;

/// Source of the project position (env `HFS_CAPTURE_MAP`): a switchable criterion so the field
/// can compare the three historical mappings without a new build.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CaptureMapMode {
    /// Position decided by the capture clip position
    /// (`project = clip_start + (tape - clip_source_start)`).
    #[default]
    Clip,
    /// Feed-domain 0 = project 0 (round-4 behaviour).
    Origin,
    /// Feed-domain 0 = first block `projectTimeSamples` (round-3 behaviour).
    Raw,
}

impl CaptureMapMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clip => "clip",
            Self::Origin => "origin",
            Self::Raw => "raw",
        }
    }
}

/// The current project-position source. `HFS_PINNED_ORIGIN` is still read as a deprecated alias
/// of `HFS_CAPTURE_MAP=raw`.
pub fn capture_map_mode() -> CaptureMapMode {
    static MODE: std::sync::OnceLock<CaptureMapMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let explicit = std::env::var("HFS_CAPTURE_MAP").ok();
        let mode = match explicit.as_deref().map(str::trim) {
            Some("origin") => CaptureMapMode::Origin,
            Some("raw") => CaptureMapMode::Raw,
            Some("clip") => CaptureMapMode::Clip,
            Some(other) => {
                log::warn!(
                    "[capture] unknown HFS_CAPTURE_MAP={other}; using clip (the mapping follows the clip)"
                );
                CaptureMapMode::Clip
            }
            None => {
                if std::env::var("HFS_PINNED_ORIGIN").is_ok_and(|value| value == "raw") {
                    log::warn!(
                        "[capture] HFS_PINNED_ORIGIN is deprecated; it now means HFS_CAPTURE_MAP=raw"
                    );
                    CaptureMapMode::Raw
                } else {
                    CaptureMapMode::Clip
                }
            }
        };
        log::info!("[capture] project mapping mode: {}", mode.as_str());
        mode
    })
}

/// Anchor policy (env `HFS_CAPTURE_ANCHOR`), orthogonal to `HFS_CAPTURE_MAP`.
pub fn capture_anchor_mode() -> crate::project_map::AnchorPolicy {
    use crate::project_map::AnchorPolicy;
    static MODE: std::sync::OnceLock<AnchorPolicy> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = match std::env::var("HFS_CAPTURE_ANCHOR")
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("playhead") => AnchorPolicy::Playhead,
            Some("clip") => AnchorPolicy::Clip,
            Some("content") => AnchorPolicy::Content,
            Some("auto") | None => AnchorPolicy::Auto,
            Some(other) => {
                log::warn!(
                    "[capture] unknown HFS_CAPTURE_ANCHOR={other}; using auto (the playhead when \
                     it falls inside the item)"
                );
                AnchorPolicy::Auto
            }
        };
        log::info!("[capture] feed anchor policy: {}", mode.as_str());
        mode
    })
}

/// The own position of one feed stream (one domain only): a pure count of frames fed so far.
/// It stores no project origin on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapeCursor {
    /// Frames fed in this pass (from 0; promotion neither resets nor reuses it).
    pub frames: u64,
    /// First host reading (diagnostic only; `NO_RAW` = unknown).
    pub first_raw: i64,
}

impl Default for TapeCursor {
    /// Handwritten, not derived: `first_raw` must default to `NO_RAW`, not 0.
    fn default() -> Self {
        Self {
            frames: 0,
            first_raw: NO_RAW,
        }
    }
}

impl TapeCursor {
    /// Reset to zero (transport event / reset).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Records the host reading of the first block (diagnostic only, not used for conversion).
    pub fn note_first_raw(&mut self, raw: i64) {
        if self.first_raw == NO_RAW {
            self.first_raw = raw;
        }
    }

    /// Position after this block (feed domain).
    pub fn advance(&mut self, frames: u32) -> u64 {
        self.frames = self.frames.saturating_add(u64::from(frames));
        self.frames
    }
}

/// The pure state of a transport session.
#[derive(Clone, Copy, Debug)]
pub struct TransportSession {
    pub epoch: u64,
    pub phase: SessionPhase,
    pub session_frames: u64,
    pub last_playing: bool,
    pub max_start_window_frames: u64,
    /// Which kind of timeline this block belongs to.
    pub feed: FeedKind,
    /// Whether the start window is already spent (single-use); only a real transport event
    /// restores it.
    pub window_spent: bool,
    /// Distinct frames with signal received while raw is pinned and `kPlaying` is off; at
    /// [`FEED_PROMOTE_SEC`] the window is promoted to [`FeedKind::Pinned`].
    pub pinned_signal_frames: u64,
    /// The feed stream's own position (see [`TapeCursor`]). Persisted in the stream geometry
    /// because this struct is rebuilt per block (see `playback.rs`).
    pub tape: TapeCursor,
}

impl Default for TransportSession {
    fn default() -> Self {
        Self {
            epoch: 0,
            phase: SessionPhase::Idle,
            session_frames: 0,
            last_playing: false,
            max_start_window_frames: 48_000,
            feed: FeedKind::Transport,
            window_spent: false,
            pinned_signal_frames: 0,
            tape: TapeCursor::default(),
        }
    }
}

/// How long a pinned feed must run before it is recognized, in seconds: half the start window,
/// so recognition happens before the window is spent.
pub const FEED_PROMOTE_SEC: f64 = 0.5;

/// Behaviour switch for pinned feeds (env `HFS_PINNED_FEED=0` disables), read once via
/// `OnceLock` because it is called on the audio thread.
pub fn pinned_feed_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("HFS_PINNED_FEED").is_ok_and(|value| value == "0" || value == "false")
    })
}

/// Transport facts seen in this block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionInput {
    pub playing: bool,
    pub playing_rising: bool,
    pub recording_rising: bool,
    pub host_reset: bool,
    pub offline: bool,
    pub frames: u32,
    /// The host position of this block equals the previous one ("pinned").
    pub pinned: bool,
    /// This block has distinct non-silent content (not a repeat of the same buffer).
    pub signal: bool,
    /// Capture is armed: never invent time while recording (it can only come from the host).
    pub armed: bool,
    /// Raw host position of this block (frames); only used for the [`TapeCursor`] first-block
    /// diagnostic.
    pub raw_start: i64,
    /// This stream already had blocks before this one. Passed explicitly because "first block"
    /// is the only evidence of the feed start (see the design notes).
    pub had_previous: bool,
}

/// State machine verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionDecision {
    pub phase: SessionPhase,
    pub new_epoch: bool,
    /// Whether this block may advance the position / write capture.
    pub transport_active: bool,
    /// The start window is open: blocks inside it advance by block length even if `kPlaying`
    /// is 0.
    pub start_window_open: bool,
    /// Feed kind after this block (for diagnostics and `playback` decisions).
    pub feed: FeedKind,
    /// This block just completed the "window -> pinned feed" promotion.
    pub promoted: bool,
    /// This block is a pinned candidate that has not reached the 0.5 s promotion yet. It still
    /// counts in the feed domain (see the design notes).
    pub candidate: bool,
    /// Frames fed before this block (feed domain, including blocks in the start window). No
    /// origin is attached: the project position comes from `project_map::ProjectMapCell`.
    pub tape_frames_before: u64,
}

impl TransportSession {
    #[cfg(test)]
    pub fn with_rate(rate: f64) -> Self {
        let mut session = Self::default();
        if rate.is_finite() && rate > 0.0 {
            session.max_start_window_frames = (rate * 1.0).round().max(1.0) as u64;
        }
        session
    }

    /// Frames of the start window (= 1 s x sample rate; see `with_rate`).
    fn window_frames(&self) -> u64 {
        self.max_start_window_frames.max(1)
    }

    /// Frames with signal needed to promote to a pinned feed (half the window; see
    /// [`FEED_PROMOTE_SEC`]).
    fn promote_frames(&self) -> u64 {
        ((self.window_frames() as f64) * FEED_PROMOTE_SEC)
            .round()
            .max(1.0) as u64
    }

    /// Rule 1: a real transport event (host reports play / offline, or a new position). It
    /// restores both the start window and the promotion count.
    fn note_transport(&mut self) {
        self.feed = FeedKind::Transport;
        self.window_spent = false;
        self.pinned_signal_frames = 0;
        // The timeline is zeroed too: keeping `frames` would make the next pinned stream count
        // on from the end of the previous one.
        self.tape.reset();
    }

    /// Advances one step. `host_reset` = host position went backwards or jumped (strong
    /// evidence of a new session). Rules: see the design notes.
    pub fn observe(&mut self, input: SessionInput) -> SessionDecision {
        // Frames fed before this block: read before any branch, `note_transport` clears it.
        let tape_frames_before = self.tape.frames;
        let mut candidate = false;
        let mut new_epoch = false;
        let mut transport_active = false;
        let mut start_window_open = false;
        let mut promoted = false;

        // Rule 1, transport first: the host walks its own timeline; a pinned feed ends here.
        if input.playing || input.offline || !input.pinned {
            self.note_transport();
        }

        if input.offline {
            if self.phase != SessionPhase::OfflineRolling {
                self.epoch = self.epoch.saturating_add(1);
                self.phase = SessionPhase::OfflineRolling;
                self.session_frames = 0;
                new_epoch = true;
            }
            self.session_frames = self.session_frames.saturating_add(u64::from(input.frames));
            self.last_playing = true;
            return SessionDecision {
                phase: self.phase,
                new_epoch,
                transport_active: true,
                start_window_open: false,
                feed: self.feed,
                promoted,
                candidate: false,
                tape_frames_before,
            };
        }

        if input.playing {
            match self.phase {
                // A real new start: into Rolling from Idle / Paused / Stopped.
                SessionPhase::Idle | SessionPhase::Paused | SessionPhase::Stopped => {
                    self.epoch = self.epoch.saturating_add(1);
                    self.session_frames = 0;
                    self.phase = SessionPhase::Rolling;
                    new_epoch = true;
                }
                // Key: pre-roll and body are one performance; no new epoch.
                SessionPhase::Starting => {
                    self.phase = SessionPhase::Rolling;
                }
                SessionPhase::Rolling | SessionPhase::OfflineRolling => {
                    self.phase = SessionPhase::Rolling;
                }
            }
            self.session_frames = self.session_frames.saturating_add(u64::from(input.frames));
            transport_active = true;
        } else if self.feed == FeedKind::Pinned {
            // Rule 2: a pinned feed runs until the host changes its tune. No new epoch, no
            // reopened window, no anchor change; the caller keeps counting by block length.
            self.phase = SessionPhase::Rolling;
            self.session_frames = self.session_frames.saturating_add(u64::from(input.frames));
            transport_active = true;
        } else if input.playing_rising || input.recording_rising {
            if self.phase != SessionPhase::Starting {
                self.epoch = self.epoch.saturating_add(1);
                self.session_frames = 0;
                self.phase = SessionPhase::Starting;
                new_epoch = true;
            }
            // Rule 4: the window is single-use; only rule 1 restores it.
            start_window_open = !self.window_spent && self.session_frames < self.window_frames();
            transport_active = start_window_open;
            self.session_frames = self.session_frames.saturating_add(u64::from(input.frames));
        } else if self.last_playing || self.phase == SessionPhase::Rolling {
            // Stop wins over the window: `kPlaying` 1 -> 0 freezes at once; never reinterpret
            // from content change/silence or extend the start window.
            self.phase = SessionPhase::Paused;
        } else if !self.window_spent
            && self.phase == SessionPhase::Starting
            && self.session_frames < self.window_frames()
        {
            // Start window: the host has not set `kPlaying` yet, but the window is bounded.
            start_window_open = true;
            transport_active = true;
            self.session_frames = self.session_frames.saturating_add(u64::from(input.frames));
        } else if self.phase != SessionPhase::Idle {
            self.phase = SessionPhase::Paused;
        }

        // Rule 3: window -> pinned feed. All three criteria (`pinned`, `signal`, `!armed`) must
        // hold; the first block counts too (see the design notes).
        if start_window_open
            && (input.pinned || !input.had_previous)
            && input.signal
            && !input.armed
        {
            candidate = true;
            self.pinned_signal_frames = self
                .pinned_signal_frames
                .saturating_add(u64::from(input.frames));
            if self.pinned_signal_frames >= self.promote_frames() {
                self.feed = FeedKind::Pinned;
                self.window_spent = true;
                self.phase = SessionPhase::Rolling;
                promoted = true;
                transport_active = true;
                start_window_open = false;
            }
        }
        // Feed-domain advance counts candidate and pinned blocks, from the first block, so the
        // position is continuous at promotion; promotion itself does not change it.
        if candidate || self.feed == FeedKind::Pinned {
            self.tape.note_first_raw(input.raw_start);
            self.tape.advance(input.frames);
        }

        // Window spent: reaching the limit means "spent"; not reopened until rule 1.
        if self.session_frames >= self.window_frames() && self.feed == FeedKind::Transport {
            self.window_spent = true;
        }

        if input.host_reset && self.phase == SessionPhase::Rolling {
            self.epoch = self.epoch.saturating_add(1);
            self.session_frames = 0;
            self.window_spent = true;
            new_epoch = true;
        }
        self.last_playing = input.playing;
        SessionDecision {
            phase: self.phase,
            new_epoch,
            transport_active,
            start_window_open,
            feed: self.feed,
            promoted,
            candidate,
            tape_frames_before,
        }
    }
}

#[cfg(test)]
mod tests;
