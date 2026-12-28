//! Host Key Relay: policy for yielding host-specific shortcuts back to the host.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/host_key_relay/mod.md

mod strokes;

#[cfg(windows)]
mod windows;

mod unavailable;

pub(crate) use strokes::{KeyCode, OwnedStrokes, Stroke};

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Probe window: waits to see whether the host acts on its own (3-4 UI ticks).
const PROBE: Duration = Duration::from_millis(90);

/// Observation window: after relaying, waits to see whether the host really moved.
const OBSERVE: Duration = Duration::from_millis(400);

const MIN_ESCAPE_GAP: Duration = Duration::from_millis(60);

/// Rate-limit window and the cap inside it.
const RATE_WINDOW: Duration = Duration::from_secs(10);
const ESCAPES_PER_WINDOW: usize = 20;

/// Lifetime of the "host handles this key itself" bookkeeping (it can be a misjudgement).
const HOST_NATIVE_TTL: Duration = Duration::from_secs(300);

/// Lifetime of the "synthetic path does not work for this key" bookkeeping.
const ESCALATION_TTL: Duration = Duration::from_secs(120);

/// Fidelity of the relay, self-reported by the primitive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fidelity {
    /// The key never reached the page: no double trigger, so no probe (built by macOS).
    #[allow(dead_code)]
    PassThrough,
    /// The page swallowed the key and we repost it; must first prove the host did not handle it.
    // Both variants are built by the Windows primitive only; they stay platform-neutral names.
    #[cfg_attr(not(windows), allow(dead_code))]
    Synthetic,
    /// Repost with real input (`SendInput`); costs a temporary focus loan, so only used after
    /// the synthetic path failed for this key (see `Arbiter::escalate`).
    #[cfg_attr(not(windows), allow(dead_code))]
    Injected,
    /// No path on this platform: take the key but neither deliver nor speak.
    #[allow(dead_code)]
    Unavailable,
}

impl Fidelity {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Fidelity::PassThrough => "pass-through",
            Fidelity::Synthetic => "synthetic",
            Fidelity::Injected => "injected",
            Fidelity::Unavailable => "unavailable",
        }
    }
}

/// Snapshot of the host play state; a play/pause flip is the only hard evidence that the host got
/// the key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Reading {
    pub(crate) playing: bool,
}

/// Structured reason for a failed relay (never parse text; `docs/thread-model.md` section 1.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EscapeError {
    /// Host window not found (bridge process, destroyed or invisible window).
    NoHostWindow,
    /// Host not in the foreground; posting now could hit another application.
    #[cfg_attr(not(windows), allow(dead_code))]
    NotForeground,
    /// The key is not in this platform's key table.
    #[cfg_attr(not(windows), allow(dead_code))]
    UnsupportedKey,
    /// The post itself failed (window destroyed meanwhile, etc.).
    #[cfg_attr(not(windows), allow(dead_code))]
    PostFailed,
}

impl EscapeError {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            EscapeError::NoHostWindow => "no-host-window",
            EscapeError::NotForeground => "not-foreground",
            EscapeError::UnsupportedKey => "unsupported-key",
            EscapeError::PostFailed => "post-failed",
        }
    }
}

/// Which level of host window this relay was posted to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TargetKind {
    /// The host thread's focus window (most likely to handle the key).
    #[cfg_attr(not(windows), allow(dead_code))]
    Focus,
    /// The last host window that had focus before the plugin took it.
    #[cfg_attr(not(windows), allow(dead_code))]
    PreviousFocus,
    /// Top of the owner chain (old behaviour).
    #[cfg_attr(not(windows), allow(dead_code))]
    RootOwner,
}

impl TargetKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TargetKind::Focus => "focus",
            TargetKind::PreviousFocus => "previous-focus",
            TargetKind::RootOwner => "root-owner",
        }
    }
}

/// Platform primitive: hands one keystroke back to the host (one call, one verdict).
pub(crate) trait HostKeyEscape {
    fn fidelity(&self) -> Fidelity;

    /// `window` = platform handle of this editor window (HWND / NSView / XID).
    /// `previous` = last host window that had focus before this editor (`None` = unknown).
    /// `prefer_injected` = the synthetic path was proven ineffective for this key (see
    /// `Arbiter::escalate`).
    ///
    /// On success returns the target level used and the fidelity actually used (diagnostics).
    fn escape(
        &mut self,
        window: usize,
        previous: Option<usize>,
        stroke: &Stroke,
        prefer_injected: bool,
    ) -> Result<(TargetKind, Fidelity), EscapeError>;

    /// Hands keyboard focus back to the host (last resort, deterministic). `previous` = last host
    /// window that had focus (see `EditorClient::previous_focus`).
    fn focus_host(&mut self, window: usize, previous: Option<usize>) -> Result<(), EscapeError>;
}

#[cfg(windows)]
pub(crate) fn escape_for_platform() -> Box<dyn HostKeyEscape> {
    Box::new(windows::WindowsEscape)
}

#[cfg(not(windows))]
pub(crate) fn escape_for_platform() -> Box<dyn HostKeyEscape> {
    Box::new(unavailable::UnavailableEscape)
}

/// What the state machine requires the caller to do (no "tell the user" effect on purpose).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Effect {
    /// Hand this keystroke back to the host. `action` is for logs only; entry B (unbound key)
    /// has no action name and passes an empty string.
    Escape { action: String, stroke: Stroke },
    /// Write one diagnostic line, no state change.
    Trace(&'static str),
}

/// Why a key was not taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RejectReason {
    /// The host handled the key itself (learned from a probe). No prompt.
    HostNative,
    /// The previous probe is still running. No prompt.
    InFlight,
    /// Rate limited. No prompt.
    RateLimited,
    /// The key is not in the key table; the caller falls back to the old message.
    UnsupportedKey,
    /// Modifier key on a synthetic-only platform; no construction site today (see the design
    /// notes).
    #[allow(dead_code)]
    ModifiedKey,
}

impl RejectReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RejectReason::HostNative => "host-native",
            RejectReason::InFlight => "in-flight",
            RejectReason::RateLimited => "rate-limited",
            RejectReason::UnsupportedKey => "unsupported-key",
            RejectReason::ModifiedKey => "modified-key",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeyVerdict {
    /// Taken (the frontend need do nothing).
    Accepted,
    Rejected(RejectReason),
}

impl KeyVerdict {
    pub(crate) fn reason(self) -> Option<&'static str> {
        match self {
            KeyVerdict::Accepted => None,
            KeyVerdict::Rejected(reason) => Some(reason.as_str()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct KeyOutcome {
    pub(crate) verdict: KeyVerdict,
    pub(crate) effects: Vec<Effect>,
}

impl KeyOutcome {
    fn accepted() -> Self {
        Self {
            verdict: KeyVerdict::Accepted,
            effects: Vec::new(),
        }
    }

    fn rejected(reason: RejectReason) -> Self {
        Self {
            verdict: KeyVerdict::Rejected(reason),
            effects: Vec::new(),
        }
    }

    fn accepted_with(effects: Vec<Effect>) -> Self {
        Self {
            verdict: KeyVerdict::Accepted,
            effects,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Gate {
    /// Wait and see whether the host handles the key itself.
    Probe,
    /// Host proven not to handle it: relay at once.
    Relay,
    /// No path on this platform.
    Unavailable,
}

#[derive(Clone, Debug)]
struct Pending {
    /// `true` = probe, `false` = observation.
    probe: bool,
    deadline: Instant,
    baseline: Option<Reading>,
    /// Whether this window may conclude "the host did not take it" (not without a reading).
    verifiable: bool,
    action: String,
    stroke: Stroke,
}

/// Relay state machine; pure logic driven by injected `Instant`s and readings.
pub(crate) struct Arbiter {
    fidelity: Fidelity,
    gate: Gate,
    /// Keys the host handled itself, per key code, with the time recorded; expiry rules in the
    /// design notes.
    host_native: HashMap<KeyCode, Instant>,
    /// Keys whose synthetic path was proven ineffective, per key code (deliver another way);
    /// expires too.
    injected: HashMap<KeyCode, Instant>,
    pending: Option<Pending>,
    last_escape: Option<Instant>,
    escapes: VecDeque<Instant>,
}

impl Arbiter {
    pub(crate) fn new(fidelity: Fidelity) -> Self {
        Self {
            fidelity,
            gate: match fidelity {
                // No double trigger without the page seeing the key: no probe.
                Fidelity::PassThrough => Gate::Relay,
                // Inject and synthetic happen after the page saw the key: probe.
                Fidelity::Synthetic | Fidelity::Injected => Gate::Probe,
                Fidelity::Unavailable => Gate::Unavailable,
            },
            host_native: HashMap::new(),
            injected: HashMap::new(),
            pending: None,
            last_escape: None,
            escapes: VecDeque::new(),
        }
    }

    pub(crate) fn fidelity(&self) -> Fidelity {
        self.fidelity
    }

    pub(crate) fn host_native_count(&mut self) -> usize {
        self.expire_host_native(Instant::now());
        self.host_native.len()
    }

    fn expire_host_native(&mut self, now: Instant) {
        self.host_native
            .retain(|_, at| now.duration_since(*at) < HOST_NATIVE_TTL);
    }

    /// The view regained focus: restart the bookkeeping.
    #[cfg(windows)]
    pub(crate) fn note_focus_regained(&mut self) {
        self.host_native.clear();
        // Probe/observation are void too (their baseline belongs to the previous focus).
        self.pending = None;
    }

    /// Entry A: a known key that is not the plugin's job; probes first. Test-only wrapper over
    /// [`Self::on_key_with`].
    #[cfg(test)]
    pub(crate) fn on_key(
        &mut self,
        now: Instant,
        action: &str,
        stroke: Stroke,
        reading: Option<Reading>,
    ) -> KeyOutcome {
        self.on_key_with(now, action, stroke, reading, true)
    }

    /// Like [`Self::on_key`] but states whether this action is verifiable via `playing`.
    pub(crate) fn on_key_with(
        &mut self,
        now: Instant,
        action: &str,
        stroke: Stroke,
        reading: Option<Reading>,
        verifiable: bool,
    ) -> KeyOutcome {
        match self.gate {
            Gate::Unavailable => {
                // Take the key but do nothing (rejecting leads the frontend to a dead end).
                return KeyOutcome::accepted_with(vec![Effect::Trace("unavailable")]);
            }
            Gate::Probe | Gate::Relay => {}
        }
        // Settle expired pending first: `ui_tick` may be gated off and leave the probe unsettled.
        self.settle_expired(now);
        self.expire_host_native(now);
        if self.host_native.contains_key(&stroke.code) {
            return KeyOutcome::rejected(RejectReason::HostNative);
        }
        // Single flight applies to probes only (a key mid-probe pollutes the baseline);
        // modifiers are left to the primitive.
        if self.pending.as_ref().is_some_and(|pending| pending.probe) {
            return KeyOutcome::rejected(RejectReason::InFlight);
        }
        if self.throttled(now) {
            return KeyOutcome::rejected(RejectReason::RateLimited);
        }
        match self.gate {
            // Unverifiable: no probe; the gate stays `Probe` (the next verifiable key must probe).
            Gate::Probe if !verifiable => {
                self.record_escape(now);
                KeyOutcome::accepted_with(vec![
                    Effect::Trace("relayed-unverified"),
                    Effect::Escape {
                        action: action.to_owned(),
                        stroke,
                    },
                ])
            }
            Gate::Probe => match reading {
                Some(baseline) => {
                    self.pending = Some(Pending {
                        probe: true,
                        deadline: now + PROBE,
                        baseline: Some(baseline),
                        verifiable: true,
                        action: action.to_owned(),
                        stroke,
                    });
                    KeyOutcome::accepted()
                }
                // No reading: relay once, observation unverifiable.
                None => {
                    self.gate = Gate::Relay;
                    self.record_escape(now);
                    self.pending = Some(Pending {
                        probe: false,
                        deadline: now + OBSERVE,
                        baseline: None,
                        verifiable: false,
                        action: action.to_owned(),
                        stroke: stroke.clone(),
                    });
                    KeyOutcome::accepted_with(vec![
                        Effect::Trace("relayed"),
                        Effect::Escape {
                            action: action.to_owned(),
                            stroke,
                        },
                    ])
                }
            },
            Gate::Relay => {
                self.record_escape(now);
                self.pending = Some(Pending {
                    probe: false,
                    deadline: now + OBSERVE,
                    baseline: reading,
                    verifiable: reading.is_some(),
                    action: action.to_owned(),
                    stroke: stroke.clone(),
                });
                KeyOutcome::accepted_with(vec![
                    Effect::Trace("relayed"),
                    Effect::Escape {
                        action: action.to_owned(),
                        stroke,
                    },
                ])
            }
            Gate::Unavailable => KeyOutcome::rejected(RejectReason::HostNative),
        }
    }

    /// Entry B: a key the plugin does not know; no probe or observation (no double trigger).
    pub(crate) fn on_unbound(&mut self, now: Instant, stroke: Stroke) -> KeyOutcome {
        if self.gate == Gate::Unavailable {
            return KeyOutcome::accepted_with(vec![Effect::Trace("unavailable")]);
        }
        self.settle_expired(now);
        self.expire_host_native(now);
        // No delivery while a probe is in flight: it would flip `playing` and the probe's key
        // would be recorded as host-native.
        if self.pending.as_ref().is_some_and(|pending| pending.probe) {
            return KeyOutcome::rejected(RejectReason::InFlight);
        }
        if self.throttled(now) {
            return KeyOutcome::rejected(RejectReason::RateLimited);
        }
        self.record_escape(now);
        KeyOutcome::accepted_with(vec![
            Effect::Trace("relayed-unbound"),
            Effect::Escape {
                action: String::new(),
                stroke,
            },
        ])
    }

    /// 20 ms tick: advances the probe/observation window.
    pub(crate) fn tick(&mut self, now: Instant, reading: Option<Reading>) -> Vec<Effect> {
        let Some(mut pending) = self.pending.take() else {
            return Vec::new();
        };

        // Late reading: upgrade the observation to verifiable (baseline = first reading).
        if pending.baseline.is_none() {
            match reading {
                Some(reading) => {
                    pending.baseline = Some(reading);
                    pending.verifiable = true;
                    self.pending = Some(pending);
                }
                None => {
                    if now < pending.deadline {
                        self.pending = Some(pending);
                    }
                    // Expired without a reading: no conclusion (verifiable=false).
                }
            }
            return Vec::new();
        }

        if reading.is_some_and(|reading| Some(reading) != pending.baseline) {
            if pending.probe {
                // The host moved by itself: it handles this key.
                self.host_native.insert(pending.stroke.code, now);
                return vec![Effect::Trace("host-native")];
            }
            return vec![Effect::Trace("accepted")];
        }

        if now < pending.deadline {
            self.pending = Some(pending);
            return Vec::new();
        }

        if pending.probe {
            // Probe verdict: the host did not move; relay once and switch to observation.
            self.gate = Gate::Relay;
            self.record_escape(now);
            let stroke = pending.stroke.clone();
            let action = pending.action.clone();
            self.pending = Some(Pending {
                probe: false,
                deadline: now + OBSERVE,
                baseline: pending.baseline,
                verifiable: true,
                action: pending.action,
                stroke: pending.stroke,
            });
            return vec![Effect::Trace("relayed"), Effect::Escape { action, stroke }];
        }

        // Observation expired, host still did not move: escalate to real input next time (silent
        // to the user; see the design notes).
        if pending.verifiable {
            if self.escalate(pending.stroke.code, now) {
                return vec![Effect::Trace("no-response"), Effect::Trace("escalate")];
            }
            return vec![Effect::Trace("no-response")];
        }
        Vec::new()
    }

    /// Voids an expired probe/observation without a verdict ("not seen", not "did not move").
    fn settle_expired(&mut self, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| now >= pending.deadline)
        {
            self.pending = None;
        }
    }

    fn throttled(&self, now: Instant) -> bool {
        if self
            .last_escape
            .is_some_and(|at| now.duration_since(at) < MIN_ESCAPE_GAP)
        {
            return true;
        }
        self.escapes
            .iter()
            .filter(|at| now.duration_since(**at) < RATE_WINDOW)
            .count()
            >= ESCAPES_PER_WINDOW
    }

    pub(crate) fn prefers_injected(&mut self, code: KeyCode) -> bool {
        self.expire_injected(Instant::now());
        self.injected.contains_key(&code)
    }

    /// Records "synthetic does not work for this key"; returns whether newly added.
    fn escalate(&mut self, code: KeyCode, now: Instant) -> bool {
        self.expire_injected(now);
        match self.injected.entry(code) {
            // Already escalated: refresh the time only, no repeated log.
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                entry.insert(now);
                false
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(now);
                true
            }
        }
    }

    fn expire_injected(&mut self, now: Instant) {
        self.injected
            .retain(|_, at| now.duration_since(*at) < ESCALATION_TTL);
    }

    fn record_escape(&mut self, now: Instant) {
        self.last_escape = Some(now);
        self.escapes.push_back(now);
        while self
            .escapes
            .front()
            .is_some_and(|at| now.duration_since(*at) >= RATE_WINDOW)
        {
            self.escapes.pop_front();
        }
    }
}

#[cfg(test)]
mod tests;
