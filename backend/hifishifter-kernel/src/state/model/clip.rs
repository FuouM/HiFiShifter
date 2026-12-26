//! `Track` and `Clip` data types, fade helpers and `Clip` methods.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::MidiTakeData;
use crate::models::PitchRange;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    /// Track group parent; `None` = root track. Always serialized for old-version readers.
    #[serde(default)]
    pub parent_id: Option<String>,
    pub order: i32,
    /// Basic track params (volume / mute / solo / compose switch / analysis algorithm) are
    /// project content and always serialized: defaults may change across versions.
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "default_gain")]
    pub volume: f32,

    #[serde(default)]
    pub compose_enabled: bool,

    #[serde(default)]
    pub pitch_analysis_algo: PitchAnalysisAlgo,

    /// Track theme color, hex string such as "#4f8ef7".
    #[serde(default)]
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    #[serde(default = "default_clip_color")]
    pub color: String,

    /// Take set: the authority for media fields in the on-disk project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<ClipTake>,
    /// The active take; filled by `normalize_takes()` after deserializing an old project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_take_id: Option<String>,
    /// Clip-level playback multiplier (REAPER Item stretch). The consumption rate is
    /// `clip_playback_rate * active_take.playback_rate`.
    #[serde(default = "default_playback_rate")]
    pub clip_playback_rate: f32,

    // ────────────────────────────────────────────────────────────────────────
    // The media/content fields below are the active take's in-memory projection (omitted on
    // disk via `skip_serializing`; the authority lives in `takes`). Call
    // `sync_take_from_flat()` after changing them and `normalize_takes()` after loading.
    // ────────────────────────────────────────────────────────────────────────
    #[serde(default, skip_serializing)]
    pub(crate) source_path: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) source_path_relative: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) duration_sec: Option<f64>,
    #[serde(default, skip_serializing)]
    pub(crate) duration_frames: Option<u64>,
    #[serde(default, skip_serializing)]
    pub(crate) source_sample_rate: Option<u32>,
    /// mtime at import (Unix seconds) to detect external replacement/deletion; runtime only.
    #[serde(skip)]
    pub(crate) source_file_mtime: Option<u64>,
    /// Source-file size in bytes, compared with mtime as the first metadata layer; runtime only.
    #[serde(skip)]
    pub(crate) source_file_size: Option<u64>,
    /// Source-file content fingerprint (active-take projection; authority in `ClipTake`).
    #[serde(default, skip_serializing)]
    pub(crate) source_file_fingerprint: Option<u64>,
    /// Content id (active-take projection; authority in `ClipTake`). It **must serialize**
    /// (the session-side timeline is rebuilt through JSON); see docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) content_id: Option<String>,
    /// Content identity (active-take projection; authority in `ClipTake`); must serialize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) content_identity: Option<ClipContentIdentity>,
    /// Waveform preview (active-take projection, cleared before save).
    #[serde(default, skip_serializing)]
    pub(crate) waveform_preview: Option<Vec<f32>>,
    #[serde(default, skip_serializing)]
    pub(crate) pitch_range: Option<PitchRange>,

    /// Take-level gain (active-take projection; authority in `ClipTake::gain`). Multiplied with
    /// `clip_gain` to get the audible gain, see [`Clip::audible_gain`].
    #[serde(default = "default_gain", skip_serializing)]
    pub(crate) gain: f32,
    /// **Item-level gain** (REAPER `D_VOL` / `VOLPAN[0]`), a layer separate from the take gain.
    #[serde(default = "default_gain")]
    pub clip_gain: f32,
    /// Clip-level mute: **the clip contributes no output** (audio: not played/exported; pitch
    /// reference: does not override the original pitch line; plain MIDI take: no preview sound).
    #[serde(default)]
    pub muted: bool,
    #[serde(alias = "trim_start_sec", default, skip_serializing)]
    pub(crate) source_start_sec: f64,
    #[serde(alias = "trim_end_sec", default, skip_serializing)]
    pub(crate) source_end_sec: f64,
    #[serde(default = "default_playback_rate", skip_serializing)]
    pub(crate) playback_rate: f32,
    #[serde(default, skip_serializing)]
    pub(crate) reversed: bool,
    /// Channel mode (active-take projection; 0..=4 as REAPER CHANMODE, [`crate::channel_mode`]).
    #[serde(default, skip_serializing)]
    pub(crate) channel_mode: i32,
    /// Source channel count (active-take projection; `None` = not recorded at import).
    #[serde(default, skip_serializing)]
    pub(crate) source_channels: Option<u16>,
    /// Loop (REAPER / VEGAS item LOOP): the **whole original media file** wraps by modulo:
    ///   forward  src(t) = floor_mod(source_start + t*rate, D)
    ///   reversed src(t) = floor_mod(source_end   - t*rate, D)
    /// with D = full media duration. Extend/trim is not limited by the media length. Persisted;
    /// projects without the field migrate from the "loop new audio blocks" setting (v4).
    #[serde(default, skip_serializing)]
    pub(crate) loop_enabled: bool,
    /// Snap offset (seconds) from the clip start, default 0; independent of reversal (still
    /// "X from the clip start"). Like the REAPER / VEGAS item snap offset; 0 when missing.
    #[serde(default)]
    pub snap_offset_sec: f64,
    #[serde(default)]
    pub fade_in_sec: f64,
    #[serde(default)]
    pub fade_out_sec: f64,
    /// Legacy named fade-in curve (read-compat only, no longer serialized).
    #[serde(default = "default_fade_curve", skip_serializing)]
    pub fade_in_curve: String,
    /// Legacy named fade-out curve (read-compat only, no longer serialized).
    #[serde(default = "default_fade_curve", skip_serializing)]
    pub fade_out_curve: String,
    /// Fade-in shape: REAPER float shape id (0..6 = linear, slight/steep convex/concave,
    /// slight/sharp S; fractional variants are REAPER encodings passed through). Default 0.
    #[serde(default)]
    pub fade_in_shape: f64,
    /// Fade-out shape (same semantics as [`Clip::fade_in_shape`]).
    #[serde(default)]
    pub fade_out_shape: f64,
    /// Fade-in curvature, REAPER `D_FADEINDIR`, range [-1, 1]; default 0.
    #[serde(default)]
    pub fade_in_dir: f64,
    /// Fade-out curvature, REAPER `D_FADEOUTDIR`, range [-1, 1]; default 0.
    #[serde(default)]
    pub fade_out_dir: f64,
    /// Fade-in S parameter (REAPER >= 7.81 `D_FADEINDIR2_NEW`), range [-1, 1]; default 0.
    /// Evaluated with [`Clip::fade_in_dir`] by [`crate::fade_curves::fade_gain_axes`]; always 0
    /// for the standalone app and old-axis hosts.
    #[serde(default)]
    pub fade_in_s: f64,
    /// Fade-out S parameter (same semantics as [`Clip::fade_in_s`]).
    #[serde(default)]
    pub fade_out_s: f64,

    /// Auto-crossfade length (seconds, derived from clip overlap; **does not overwrite the
    /// manual fade**). Render/display use the effective fade: auto if `> 0`, else manual.
    #[serde(default)]
    pub auto_fade_in_sec: f64,
    #[serde(default)]
    pub auto_fade_out_sec: f64,

    /// Clip-level vocoder curve override (`None` = use the track-level extra_curves).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_curves: Option<HashMap<String, Vec<f32>>>,

    /// Clip-level vocoder static-param override (`None` = use the track-level extra_params).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_params: Option<HashMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formant_morph: Option<ClipFormantMorph>,

    /// MIDI note data (active-take projection; MIDI clips without audio only). Coordinates are
    /// **source-domain** (invariant PN in [`ClipTake::midi_note_data`]), not clip-relative:
    /// the two coincide only when `source_start_sec == 0` and the rate is 1.
    #[serde(default, skip_serializing)]
    pub(crate) midi_note_data: Option<Vec<MidiNoteEvent>>,

    /// Whether pitch_orig assembly fills gaps between MIDI notes (legacy mirror).
    #[serde(default, skip_serializing)]
    pub(crate) midi_fill_gaps: bool,

    /// Active-take projection of the MIDI take (not persisted; authority in `ClipTake.midi_take`).
    #[serde(default, skip_serializing)]
    pub(crate) midi_take: Option<MidiTakeData>,

    /// Loop **wrap period** (source-domain seconds); `None` = total media duration. The
    /// assembler fills it when it knows the SOURCE SECTION length (see [`clip_loop_period_sec`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_period_sec: Option<f64>,
}

/// Legacy named curve enum -> (REAPER float shape id, curvature). Read-compat migration only
/// (the `fade_in_curve` / `fade_out_curve` strings of v3 and early v4 projects). The old
/// curves only affected render decoration and the audio engine never applied them, so the
/// approximation causes no audible regression:
/// - linear -> shape 0; exponential -> shape 2 (slight concave); logarithmic -> shape 1
///   (slight convex); sine / scurve -> shape 5 (slight S).
pub fn legacy_curve_to_fade_spec(curve: &str) -> (f64, f64) {
    match curve {
        "exponential" => (2.0, 0.0),
        "logarithmic" => (1.0, 0.0),
        "sine" | "scurve" => (5.0, 0.0),
        _ => (0.0, 0.0),
    }
}

/// Clamps a possibly negative curvature to REAPER's allowed range [-1, 1].
pub fn clamp_fade_dir(dir: f64) -> f64 {
    dir.clamp(-1.0, 1.0)
}

/// Split-transition fade curve preset id -> (shape id, fade-in default curvature, fade-out
/// default curvature), matching the frontend `reaperFade.ts` `FADE_PRESETS` /
/// `DEFAULT_FADE_DIR_BY_SHAPE` (tuple order shape / dir-in / dir-out). `"keep"` is intercepted
/// by the caller as `curve=None`; unknown values return `None` (treated as "no change").
pub fn split_transition_curve_spec(curve: &str) -> Option<(f64, f64, f64)> {
    match curve {
        "linear" => Some((0.0, 0.0, 0.0)),
        "convexSlight" => Some((1.0, 0.0, 0.0)),
        "lateSlight" => Some((2.0, 1.0, -1.0)),
        "convexSharp" => Some((3.0, -1.0, 1.0)),
        "lateSharp" => Some((4.0, 1.0, -1.0)),
        "sSlight" => Some((5.0, 0.0, 0.0)),
        "sSharp" => Some((6.0, 0.0, 0.0)),
        _ => None,
    }
}

impl Clip {
    fn active_take_mut(&mut self) -> Option<&mut ClipTake> {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let index = self
            .active_take_index()
            .min(self.takes.len().saturating_sub(1));
        self.takes.get_mut(index)
    }

    fn active_take_ref(&self) -> Option<&ClipTake> {
        self.takes.get(self.active_take_index())
    }

    /// The **only writer** of content identity: writes the flat projection and the active take
    /// together (writing only the projection is overwritten by the take's empty value on the
    /// next `sync_take_from_flat()`; writing only the take leaves projection readers stale).
    pub fn set_content_identity(&mut self, identity: ClipContentIdentity) {
        self.content_identity = Some(identity.clone());
        let index = self
            .active_take_index()
            .min(self.takes.len().saturating_sub(1));
        if let Some(take) = self.takes.get_mut(index) {
            take.content_identity = Some(identity);
        }
    }

    /// This clip's **content identity**: the publisher's value wins, otherwise a fallback is
    /// synthesized from its media reference. The fallback must exist (no identity means no
    /// analysis) and is also a reading: using it means a publish point missed (see the
    /// rate-limited DEBUG below). It is written into the field at the load boundary
    /// ([Self::normalize_takes]), so it is not "read live in the key" (see docs).
    pub fn resolved_content_identity(&self) -> Option<ClipContentIdentity> {
        if let Some(identity) = self.content_identity.as_ref() {
            return Some(identity.clone());
        }
        let derived = self.synthesize_content_identity();
        if derived.is_some() {
            crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                &format!("pitch.identity.derived.{}", self.id),
                format_args!(
                    "[pitch] clip {} carries no published content identity; deriving one from its media reference (a publish point is missing)",
                    self.id
                ),
            );
        }
        derived
    }

    /// **Fallback synthesis** of content identity from the clip's referenced content when the
    /// publisher gave none. It runs once at the load boundary ([Self::normalize_takes]) and
    /// is stored in the clip, so every view reads one value; reading per view inside the key
    /// is what produced "two keys for one content" (see docs).
    fn synthesize_content_identity(&self) -> Option<ClipContentIdentity> {
        if let Some(content_id) = self.content_id.as_deref().filter(|id| !id.is_empty()) {
            return Some(ClipContentIdentity::from_published_token(content_id));
        }
        let path = self
            .source_path
            .as_deref()
            .filter(|path| !path.is_empty())?;
        Some(ClipContentIdentity::for_file(path))
    }

    pub fn has_pitch_source(&self) -> bool {
        self.active_take_ref()
            .is_some_and(ClipTake::has_pitch_source)
            || (self.midi_note_data.is_some() && !self.is_midi_take())
    }

    pub fn is_midi_take(&self) -> bool {
        self.active_take_ref().is_some_and(ClipTake::is_midi_take)
    }

    pub fn midi_content_kind(&self) -> Option<MidiContentKind> {
        self.active_take_ref()
            .and_then(ClipTake::midi_content_kind)
            .or_else(|| {
                self.midi_note_data
                    .as_ref()
                    .map(|_| MidiContentKind::PitchReference)
            })
    }

    pub fn pitch_source_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        self.active_take_ref()
            .and_then(ClipTake::pitch_source_notes)
            .or_else(|| self.midi_note_data.clone())
    }

    pub fn midi_display_notes(&self) -> Option<&[MidiNoteEvent]> {
        self.active_take_ref()
            .and_then(ClipTake::midi_display_notes)
            .or(self.midi_note_data.as_deref())
    }

    pub fn midi_content_length_sec(&self) -> Option<f64> {
        self.active_take_ref()
            .and_then(ClipTake::midi_content_length_sec)
            .or_else(|| {
                self.midi_note_data.as_ref().and_then(|notes| {
                    let end = notes.iter().map(|note| note.end_sec).fold(0.0f64, f64::max);
                    (end.is_finite() && end > 0.0).then_some(end)
                })
            })
    }

    /// The only writer of authoritative MIDI content at **clip level**; writes the full
    /// projection and the compatibility mirror. Division of labor with
    /// `ClipTake::set_midi_take` (D-15): all semantics (normalization, content hash, the
    /// `duration_sec` projection, "fill `source_end_sec` only when the window is empty") live
    /// there; this function only ensures a take exists, delegates, and projects back. The two
    /// same-named functions once diverged (see docs).
    pub fn set_midi_take(&mut self, data: MidiTakeData) {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let take_id = self
            .active_take_id
            .clone()
            .or_else(|| self.takes.first().map(|take| take.id.clone()));
        if let Some(take_id) = take_id {
            if let Some(take) = self.takes.iter_mut().find(|take| take.id == take_id) {
                take.set_midi_take(data);
                let take = take.clone();
                take.apply_to_clip(self);
            }
        }
    }

    pub fn set_pitch_reference_notes(&mut self, notes: Vec<MidiNoteEvent>, fill_gaps: bool) {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let take_id = self
            .active_take_id
            .clone()
            .or_else(|| self.takes.first().map(|take| take.id.clone()));
        if let Some(take_id) = take_id {
            if let Some(take) = self.takes.iter_mut().find(|take| take.id == take_id) {
                take.set_pitch_reference_notes(notes, fill_gaps);
                let take = take.clone();
                take.apply_to_clip(self);
            }
        }
    }

    pub fn clear_midi_take(&mut self) {
        if let Some(take) = self.active_take_mut() {
            take.clear_midi_take();
            let take = take.clone();
            take.apply_to_clip(self);
        }
    }

    pub fn sync_legacy_midi_mirror(&mut self) {
        for take in &mut self.takes {
            take.sync_legacy_midi_mirror();
        }
        if let Some(take) = self.takes.get(self.active_take_index()).cloned() {
            take.apply_to_clip(self);
        }
    }
    /// The clip's current **audible** linear gain (item x take). One entry point: multiplying
    /// the two layers in render / mix / export / waveform separately risks a missed factor
    /// that unit tests hardly show.
    pub fn item_gain(&self) -> f32 {
        crate::gain::clamp_gain(self.clip_gain)
    }

    /// Active take layer (REAPER take D_VOL). **Sign-preserving**: negative = polarity inversion.
    pub fn take_gain(&self) -> f32 {
        crate::gain::clamp_take_gain(self.gain)
    }

    /// Audible gain (AppOwned): item x take, polarity kept. Each layer is clamped; the product
    /// is only overflow-clamped (+-GAIN_PRODUCT_MAX). A non-finite product falls back to 1.0.
    pub fn audible_gain(&self) -> f32 {
        let product = self.item_gain() * self.take_gain();
        if !product.is_finite() {
            1.0
        } else {
            product.clamp(
                -crate::gain::GAIN_PRODUCT_MAX,
                crate::gain::GAIN_PRODUCT_MAX,
            )
        }
    }

    /// Magnitude for waveform / header use: the absolute value of the audible gain.
    pub fn audible_gain_abs(&self) -> f32 {
        self.audible_gain().abs()
    }

    /// Render gain per ownership scope. Under HostOwned (ARA) the host applies item / take /
    /// track, so this process must return 1.0; display still reads item_gain / take_gain.
    pub fn render_gain(&self, scope: crate::gain::GainScope) -> f32 {
        match scope {
            crate::gain::GainScope::AppOwned => self.audible_gain(),
            crate::gain::GainScope::HostOwned => 1.0,
        }
    }

    /// Stamps this clip's takes with the "user explicitly set channel mode" seal (all takes
    /// when `all_takes`, following "sync edit all takes", else only the active take); the auto
    /// channel scan skips sealed takes. Each seal records the take's mode at the time
    /// (`chosen_mode`), which makes it trusted (see `ChannelDecisionRecord::is_trusted_user_seal`).
    pub fn seal_user_channel_mode(&mut self, all_takes: bool) {
        let active_id = self.active_take_id.clone();
        for take in self.takes.iter_mut() {
            let is_active = active_id.as_deref() == Some(take.id.as_str());
            if all_takes || is_active {
                take.channel_decision = Some(crate::channel_decision::ChannelDecisionRecord::user(
                    take.channel_mode,
                ));
            }
        }
    }
    /// Read-time compatibility: converts the legacy named curve strings to (shape, dir). Only
    /// an empty string counts as "unset" (VocalShifter imports use it as a sentinel), because
    /// `#[serde(default)]` cannot tell "default 0" from "explicit 0" while old data with any
    /// fade always has a non-empty curve string.
    pub fn reconcile_legacy_fade_fields(&mut self) {
        let (in_shape, in_dir) = legacy_curve_to_fade_spec(&self.fade_in_curve);
        if !self.fade_in_curve.is_empty() {
            self.fade_in_shape = in_shape;
            self.fade_in_dir = in_dir;
            self.fade_in_curve.clear();
        }
        let (out_shape, out_dir) = legacy_curve_to_fade_spec(&self.fade_out_curve);
        if !self.fade_out_curve.is_empty() {
            self.fade_out_shape = out_shape;
            self.fade_out_dir = out_dir;
            self.fade_out_curve.clear();
        }
        self.fade_in_dir = clamp_fade_dir(self.fade_in_dir);
        self.fade_out_dir = clamp_fade_dir(self.fade_out_dir);
    }

    /// Effective fade-in length: the auto crossfade value when active, else the manual one.
    pub fn effective_fade_in_sec(&self) -> f64 {
        if self.auto_fade_in_sec > 0.0 {
            self.auto_fade_in_sec
        } else {
            self.fade_in_sec
        }
    }

    /// Effective fade-out length: the auto crossfade value when active, else the manual one.
    pub fn effective_fade_out_sec(&self) -> f64 {
        if self.auto_fade_out_sec > 0.0 {
            self.auto_fade_out_sec
        } else {
            self.fade_out_sec
        }
    }

    /// Index of the active take; 0 when `takes` is empty (call `normalize_takes()` first).
    pub fn active_take_index(&self) -> usize {
        self.active_take_id
            .as_deref()
            .and_then(|id| self.takes.iter().position(|t| t.id == id))
            .unwrap_or(0)
    }

    /// The active take. `takes` must be non-empty (deserialization / construction boundaries
    /// all call `normalize_takes()`).
    pub fn active_take(&self) -> &ClipTake {
        assert!(
            !self.takes.is_empty(),
            "active_take() on empty takes — normalize_takes() must run at load/construct boundaries"
        );
        let idx = self.active_take_index().min(self.takes.len() - 1);
        &self.takes[idx]
    }

    pub fn take(&self, take_id: &str) -> Option<&ClipTake> {
        self.takes.iter().find(|t| t.id == take_id)
    }

    /// Repairs a **collapsed** source window (span <= 1e-9, or either end non-finite). Only
    /// collapse is repaired, not rewritten by the derived formula: for loop and reversed the
    /// stored `source_end_sec` is an independent anchor whose difference from the derived
    /// value is legal (see docs). Returns whether anything changed (the caller logs and
    /// re-syncs the take projection).
    pub fn normalize_source_window(&mut self) -> bool {
        /// A period three orders of magnitude below one frame (5 ms) has no displayable
        /// meaning and must be cleared: consumers expand `ceil(span / period)` blocks per
        /// source clip, and 1e-7 s on a 257 s clip OOMs the JS heap (see docs). `None` lets
        /// the derivation fall back to content duration / window span (always > one frame).
        const LOOP_PERIOD_MIN_SEC: f64 = 1e-6;
        let mut changed = false;
        if let Some(period) = self.loop_period_sec {
            if !period.is_finite() || period <= LOOP_PERIOD_MIN_SEC {
                self.loop_period_sec = None;
                changed = true;
            }
        }
        let start = self.source_start_sec;
        let end = self.source_end_sec;
        let finite = start.is_finite() && end.is_finite();
        /*
         * Two states with no legal interpretation: **collapse** (span <= 1e-9: the period goes
         * to 0 and a 115 s clip is amplified 23,042 times) and **inversion** (loop window
         * `end < start`: the span is negative and the wrap math runs backwards; the old guard
         * looked at `|end - start|` and missed it). Reversed is not in this list:
         * `source_start = source_end - span` always has `start < end`.
         */
        let inside_out = finite && self.loop_enabled && end < start - 1e-9;
        if finite && !inside_out && (end - start).abs() > 1e-9 {
            return changed;
        }
        let rate = if self.playback_rate.is_finite() && self.playback_rate > 1e-6 {
            self.playback_rate as f64
        } else {
            1.0
        };
        // As frontend `clipSourceWindow.MIN_SPAN_SEC`: a zero-length clip still needs a span.
        let consumed = (self.length_sec.max(0.0) * rate).max(1e-6);
        let repaired_start = if start.is_finite() { start } else { 0.0 };
        let repaired_end = if self.loop_enabled {
            // Loop: prefer one full wrap period (the same D the audio/curve read).
            match clip_source_media_duration_sec(self) {
                Some(duration) if duration.is_finite() && duration > 1e-9 => {
                    repaired_start + duration
                }
                _ => repaired_start + consumed,
            }
        } else {
            repaired_start + consumed
        };
        self.source_start_sec = repaired_start;
        self.source_end_sec = repaired_end;
        changed = true;
        changed
    }

    /// Writes the active-take projection back into its `takes` entry (building a take when
    /// `takes` is empty); for old-project deserialization and sync after runtime edits.
    pub fn sync_take_from_flat(&mut self) {
        let mut projection = ClipTake::from_clip(self);
        if self.takes.is_empty() {
            projection.normalize_midi_take();
            self.active_take_id = Some(projection.id.clone());
            self.takes.push(projection);
            return;
        }
        let idx = self.active_take_index().min(self.takes.len() - 1);
        let existing = self.takes[idx].clone();
        projection.id = existing.id.clone();
        projection.name = existing.name.clone();
        projection.stretch_markers = existing.stretch_markers;
        projection.envelopes = existing.envelopes;
        // Syllable analysis is take-authoritative, not in the clip projection: inherit it
        // explicitly or every sync (load / save / drag) erases it and reopening loses blocks.
        projection.syllable_analysis = existing.syllable_analysis;
        projection.game_block_baseline = existing.game_block_baseline;
        // The decision record is take-authoritative: inherit it explicitly or every
        // `sync_clip_takes_from_flat()` erases it and the collapse verdict is re-decided.
        projection.channel_decision = existing.channel_decision;
        if existing.source_file_mtime.is_some() {
            projection.source_file_mtime = existing.source_file_mtime;
        }
        if existing.source_file_size.is_some() {
            projection.source_file_size = existing.source_file_size;
        }
        if projection.source_file_fingerprint.is_none() {
            projection.source_file_fingerprint = existing.source_file_fingerprint;
        }
        if projection.content_id.is_none() {
            projection.content_id = existing.content_id;
        }
        // Same discipline for identity: inherit the existing authority when the projection has
        // none, or every sync erases the publisher's identity and the key falls back to the
        // live-read path (two views, two keys).
        if projection.content_identity.is_none() {
            projection.content_identity = existing.content_identity;
        }
        // MIDI content absent from the flat projection inherits the existing authority (see
        // `ClipTake::midi_take`), or every audio-field sync erases freshly imported MIDI.
        if projection.midi_take.is_none() {
            projection.midi_take = existing.midi_take;
        }
        projection.normalize_midi_take();
        self.active_take_id = Some(existing.id);
        self.takes[idx] = projection;
    }

    /// Unified normalization: a legacy project (no takes) builds one take from the projection;
    /// otherwise the active take is materialized into the projection. Call at every
    /// load / merge / construction boundary.
    pub fn normalize_takes(&mut self) {
        // The fallback identity must be filled before projection: `ClipTake::from_clip` moves
        // it into the take (see `synthesize_content_identity`).
        if self.content_identity.is_none() {
            if let Some(identity) = self.synthesize_content_identity() {
                // Write both projections: writing only the flat one leaves the take at `None`,
                // yet `inherit_media` / project save read the take and would lose the identity.
                self.set_content_identity(identity);
            }
        }
        // Normalize the raw channel mode first (out of range -> Normal), then materialize.
        for take in &mut self.takes {
            take.channel_mode =
                crate::channel_mode::TakeChannelMode::normalize_raw(take.channel_mode);
            take.normalize_midi_take();
        }
        if self.takes.is_empty() {
            self.sync_take_from_flat();
            return;
        }
        let idx = self.active_take_index().min(self.takes.len() - 1);
        let take = self.takes[idx].clone();
        self.active_take_id = Some(take.id.clone());
        take.apply_to_clip(self);
    }

    /// Promotes a legacy project's single gain layer to the item layer (one-time, idempotent).
    /// Only when the item layer is still 1.0 and all take gains are equal: moving G to the item
    /// and setting each take to 1 leaves `clip_gain * take.gain` bit-identical. Differing take
    /// gains cannot be represented by one number and stay as they are. Returns whether it changed.
    pub fn migrate_legacy_gain_split(&mut self) -> bool {
        if self.takes.is_empty() || (self.clip_gain - 1.0).abs() > f32::EPSILON {
            return false;
        }
        let first = self.takes[0].gain;
        if !self
            .takes
            .iter()
            .all(|take| (take.gain - first).abs() < 1e-6)
        {
            return false;
        }
        if (first - 1.0).abs() < 1e-6 {
            return false;
        }
        self.clip_gain = crate::gain::clamp_gain(first);
        for take in &mut self.takes {
            take.gain = 1.0;
        }
        self.gain = 1.0;
        true
    }

    /// Channel mode of the active take (Normal when `takes` is empty; no projection needed).
    pub fn take_channel_mode(&self) -> crate::channel_mode::TakeChannelMode {
        crate::channel_mode::TakeChannelMode::from_raw(self.channel_mode)
    }

    /// Source channel count of the active take (`None` when unrecorded).
    pub fn take_source_channels(&self) -> Option<u16> {
        self.source_channels
    }

    /// Clears the waveform preview cache (active projection + all takes). Called before clip
    /// export / cross-process clipboard serialization: clearing only the projection is not
    /// enough: leftover take previews flow back on the next normalize/sync and bloat the payload.
    pub fn clear_waveform_preview_caches(&mut self) {
        self.waveform_preview = None;
        for take in &mut self.takes {
            take.waveform_preview = None;
        }
    }

    /// Switches the active take and materializes it into the projection.
    pub fn switch_active_take(&mut self, take_id: &str) -> Result<(), String> {
        if self.takes.is_empty() {
            self.sync_take_from_flat();
        }
        let idx = self
            .takes
            .iter()
            .position(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        self.active_take_id = Some(self.takes[idx].id.clone());
        let take = self.takes[idx].clone();
        take.apply_to_clip(self);
        Ok(())
    }

    /// Cycles the active take; a no-op with a single take.
    pub fn cycle_active_take(&mut self, direction: i32) -> bool {
        if self.takes.len() <= 1 {
            return false;
        }
        let current = self.active_take_index();
        let next = if direction >= 0 {
            (current + 1) % self.takes.len()
        } else {
            (current + self.takes.len() - 1) % self.takes.len()
        };
        let next_id = self.takes[next].id.clone();
        self.active_take_id = Some(next_id.clone());
        if let Some(take) = self.take(&next_id).cloned() {
            take.apply_to_clip(self);
        }
        true
    }

    /// Generates fresh take ids for copy / paste / cross-project merge, keeping `active` pointing.
    pub fn remap_take_ids(&mut self) {
        let old_active = self.active_take_id.clone();
        let mut new_active = None;
        for take in &mut self.takes {
            let old_id = take.id.clone();
            let new_id = new_id("take");
            if old_active.as_deref() == Some(old_id.as_str()) {
                new_active = Some(new_id.clone());
            }
            take.id = new_id;
        }
        if let Some(active) = new_active {
            self.active_take_id = Some(active);
        } else if !self.takes.is_empty() {
            self.active_take_id = Some(self.takes[0].id.clone());
        }
    }

    /// Appends a take and returns its id.
    pub fn add_take(&mut self, take: ClipTake) -> String {
        let id = if take.id.is_empty() {
            new_id("take")
        } else {
            take.id.clone()
        };
        let mut take = take;
        take.id = id.clone();
        self.takes.push(take);
        id
    }

    /// Deletes a take (not the last one); deleting the active take switches to the first.
    pub fn remove_take(&mut self, take_id: &str) -> Result<(), String> {
        if self.takes.len() <= 1 {
            return Err("cannot remove the last take".to_string());
        }
        let idx = self
            .takes
            .iter()
            .position(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        let removing_active = self.active_take_id.as_deref() == Some(take_id);
        self.takes.remove(idx);
        if removing_active {
            let first_id = self.takes[0].id.clone();
            self.switch_active_take(&first_id)?;
        }
        Ok(())
    }

    /// Renames a take.
    pub fn rename_take(&mut self, take_id: &str, name: &str) -> Result<(), String> {
        let found = self
            .takes
            .iter_mut()
            .find(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {}", take_id))?;
        found.name = name.trim().to_string();
        Ok(())
    }
}
