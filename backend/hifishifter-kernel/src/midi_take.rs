//! MIDI Take data model, migration and derivation algorithms.
//!
//! [`MidiTakeData`] is the authority for take-level MIDI content;
//! [`MidiTakeData::pitch_source`] is its optional derivation rule.
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_take.md

use crate::midi_import::MidiNoteEvent;
use serde::{Deserialize, Serialize};

/// Physical upper bound of a take's content length (seconds): 24 hours. Must equal the
/// frontend `MIDI_TAKE_LENGTH.max` (see docs page).
pub const MIDI_TAKE_MAX_SEC: f64 = 86_400.0;

/// Legacy MIDI Take purpose (read-only migration type): the deserialization target of
/// `MidiTakeData.role`. [`MidiTakeData::normalize`] folds it into `pitch_source` and clears
/// it; it is never saved (`skip_serializing`). New code must use
/// [`MidiTakeData::has_pitch_source`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MidiTakeRole {
    #[default]
    MidiTake,
    PitchReference,
}

/// Polyphony flattening policy. Channel selection lives in [`PitchSourceOptions::channels`],
/// so only "which note wins when several sound" remains here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MidiFlattenMode {
    /// The highest of the simultaneously sounding notes wins (legacy behavior).
    #[default]
    Highest,
    /// The lowest of the simultaneously sounding notes wins.
    Lowest,
}

/// Pitch source: this take acting as a source of `pitch_orig`. A derivation (a function of
/// the content), not an exclusive role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PitchSourceOptions {
    /// Channel mask taking part in the derivation (bit i = channel i). 0xFFFF = all channels.
    ///
    /// A mask rather than `Channel(u8)`: "only channel 3" and "channels 1 and 3" are values of
    /// one concept, and the old `MidiFlattenMode::Channel(u8)` forced one clip per channel.
    #[serde(default = "default_pitch_source_channels")]
    pub channels: u16,
    /// Polyphony flattening: highest / lowest of the simultaneous notes.
    #[serde(default)]
    pub flatten: MidiFlattenMode,
    /// Whether to fill between the first and last note (legacy `midi_fill_gaps`, at assembly).
    #[serde(default)]
    pub fill_gaps: bool,
}

/// Pitch-source state: the switch and the rules are two fields. Turning it off only flips
/// `enabled` and keeps `options` (see docs page).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PitchSourceState {
    /// Whether it takes part in derivation / assembly / export as a pitch source.
    pub enabled: bool,
    /// Derivation rules; kept while disabled.
    pub options: PitchSourceOptions,
}

impl PitchSourceState {
    /// Enabled with the given rules (picking a rule in the menu also switches it on).
    pub fn enabled_with(options: PitchSourceOptions) -> Self {
        Self {
            enabled: true,
            options,
        }
    }

    /// Whether this is the factory default (disabled, default rules); omitted when saving.
    pub fn is_default(&self) -> bool {
        !self.enabled && self.options == PitchSourceOptions::default()
    }
}

/// The two legacy shapes; both are folded into PitchSourceState when read.
#[derive(Deserialize)]
#[serde(untagged)]
enum PitchSourceStateRepr {
    /// New shape: { enabled, options }. `enabled` is required, or any object would match.
    State {
        enabled: bool,
        #[serde(default)]
        options: PitchSourceOptions,
    },
    /// Legacy shape: { channels, flatten, fill_gaps } = enabled.
    Legacy(PitchSourceOptions),
}

impl<'de> Deserialize<'de> for PitchSourceState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let repr = PitchSourceStateRepr::deserialize(deserializer)?;
        Ok(match repr {
            PitchSourceStateRepr::State { enabled, options } => Self { enabled, options },
            PitchSourceStateRepr::Legacy(options) => Self {
                enabled: true,
                options,
            },
        })
    }
}

/// All 16 channels take part in the derivation.
pub fn default_pitch_source_channels() -> u16 {
    0xFFFF
}

/// Total-order key for a pitch: maps f32 to an order-preserving u32 (negatives inverted,
/// non-negatives get the sign bit flipped). `f32` has no `Ord`, and the key order of
/// `BTreeSet<(u32, usize)>` equals `total_cmp` (notes are clamped to 0..=127 by `normalize`).
pub fn pitch_order_key(value: f32) -> u32 {
    let bits = value.to_bits();
    if bits & 0x8000_0000 != 0 {
        !bits
    } else {
        bits ^ 0x8000_0000
    }
}

impl Default for PitchSourceOptions {
    fn default() -> Self {
        Self {
            channels: default_pitch_source_channels(),
            flatten: MidiFlattenMode::Highest,
            fill_gaps: false,
        }
    }
}

impl PitchSourceOptions {
    /// Whether the channel takes part (out-of-range channels count as on, so old data keeps notes).
    pub fn channel_enabled(&self, channel: u8) -> bool {
        if channel >= 16 {
            return true;
        }
        self.channels & (1 << channel) != 0
    }

    /// The only channel in the mask (for the "source: channel N only" menu check state).
    pub fn single_channel(&self) -> Option<u8> {
        let mut found = None;
        for channel in 0..16u8 {
            if self.channels & (1 << channel) == 0 {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(channel);
        }
        found
    }

    /// Whether the mask is empty (same as empty content; "restore all channels" stays available).
    pub fn is_empty(&self) -> bool {
        // `channels` is a u16 already; `& 0xFFFF` would be a no-op.
        self.channels == 0
    }
}

/// Where the pitch line comes from (standalone app's "from MIDI clip" provenance). Kept apart
/// from [`PitchSourceState`] to keep that `Copy`; it does not take part in flattening
/// (see docs page).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PitchSourceTarget {
    /// Its own notes (default; always this in the plugin).
    #[default]
    Own,
    /// Standalone app "from MIDI clip": the notes are already in this take; only provenance stays.
    Clip {
        clip_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take_id: Option<String>,
    },
}

impl PitchSourceTarget {
    /// Whether this is "its own notes"; omitted when saving.
    pub fn is_own(&self) -> bool {
        matches!(self, Self::Own)
    }

    /// Source clip id (own notes have no provenance).
    pub fn clip_id(&self) -> Option<&str> {
        match self {
            Self::Own => None,
            Self::Clip { clip_id, .. } => Some(clip_id),
        }
    }

    /// Source take id (empty = the source clip's active take).
    pub fn take_id(&self) -> Option<&str> {
        match self {
            Self::Own => None,
            Self::Clip { take_id, .. } => take_id.as_deref().filter(|id| !id.is_empty()),
        }
    }
}

/// Legacy flatten mode (including the removed `Channel(u8)`); only for reading old projects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiFlattenModeLegacy {
    #[default]
    Highest,
    Lowest,
    Channel(u8),
}

/// Legacy `pitch_reference` options; only for reading old projects. A `skip_serializing`
/// private field confines the migration debt to [`MidiTakeData::normalize`] instead of a
/// hand-written Deserialize.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct LegacyPitchReferenceOptions {
    #[serde(default)]
    pub fill_gaps: bool,
    #[serde(default)]
    pub flatten: MidiFlattenModeLegacy,
}

/// MIDI expression/control events that do not affect note pairing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiExpressionEvent {
    pub time_sec: f64,
    pub kind: MidiExpressionKind,
}

/// One kind of MIDI expression event. Keeps raw semantics and runs no device logic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiExpressionKind {
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    /// -8192..=8191 (MIDI 1.0 14-bit bend, center 0).
    PitchBend {
        channel: u8,
        value: i16,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    ChannelAftertouch {
        channel: u8,
        value: u8,
    },
    PolyAftertouch {
        channel: u8,
        key: u8,
        value: u8,
    },
    SysEx {
        data: Vec<u8>,
    },
    Meta {
        kind: u8,
        data: Vec<u8>,
    },
    /// A host event-table message that cannot be made semantic but must be written back as is.
    /// Translating SysEx / Meta / private state would lose bytes on re-encoding; Raw keeps the
    /// whole message, so the list may be read-only but write-back stays byte-lossless.
    Raw {
        data: Vec<u8>,
    },
}

/// Whether controller events can be written back to the host losslessly. An explicit
/// capability bit because the plugin write-back (`MIDI_SetAllEvts`) silently drops sys_ex and
/// meta; it is computed on read (see docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExpressionRoundTrip {
    /// Write-back is lossless (standalone app, or the take has no sys_ex / meta).
    Full,
    /// Only notes and controller events can be written back; sys_ex / meta would be lost, so
    /// controller lanes are read-only.
    NotesAndControllersOnly,
}

/// MIDI audition settings. Monitoring only: never enters `pitch_orig`, mixdown export or the
/// render cache.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiPreviewSettings {
    #[serde(default = "default_preview_enabled")]
    pub enabled: bool,
    #[serde(default = "default_preview_gain_db")]
    pub gain_db: f32,
    #[serde(default)]
    pub timbre: MidiPreviewTimbre,
    #[serde(default = "default_preview_polyphony")]
    pub polyphony: u16,
    /// Audition channel mask: bit i set = channel i is audible (default all on). It is an
    /// audition setting, not a clip property: switching channels touches no notes, no
    /// content_hash, and is never written back to the host.
    #[serde(default = "default_preview_channels")]
    pub channels: u16,
}

/// All 16 channels are audible.
fn default_preview_channels() -> u16 {
    0xFFFF
}

impl MidiPreviewSettings {
    /// Whether the channel is audible (out-of-range channels count as on, so old data keeps notes).
    pub fn channel_enabled(&self, channel: u8) -> bool {
        if channel >= 16 {
            return true;
        }
        self.channels & (1 << channel) != 0
    }
}

fn default_preview_enabled() -> bool {
    true
}
fn default_preview_gain_db() -> f32 {
    -12.0
}
fn default_preview_polyphony() -> u16 {
    32
}
/// Patch of the audition settings: only the given fields change. Not a whole settings
/// struct, because rebuilding `MidiPreviewSettings::default()` would reset timbre/polyphony.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiPreviewPatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub gain_db: Option<f32>,
    #[serde(default)]
    pub timbre: Option<MidiPreviewTimbre>,
    #[serde(default)]
    pub polyphony: Option<u16>,
    /// Audition channel mask (bit i = channel i).
    #[serde(default)]
    pub channels: Option<u16>,
}

impl MidiPreviewPatch {
    pub fn apply(self, settings: &mut MidiPreviewSettings) {
        if let Some(enabled) = self.enabled {
            settings.enabled = enabled;
        }
        if let Some(gain) = self.gain_db.filter(|gain| gain.is_finite()) {
            settings.gain_db = gain.clamp(-60.0, 12.0);
        }
        if let Some(timbre) = self.timbre {
            settings.timbre = timbre;
        }
        if let Some(polyphony) = self.polyphony {
            settings.polyphony = polyphony.clamp(1, 64);
        }
        if let Some(channels) = self.channels {
            settings.channels = channels;
        }
    }
}

impl Default for MidiPreviewSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            gain_db: -12.0,
            timbre: MidiPreviewTimbre::default(),
            polyphony: 32,
            channels: default_preview_channels(),
        }
    }
}

/// Audition timbre: three lightweight reference timbres, not a GM emulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MidiPreviewTimbre {
    #[default]
    SoftSine,
    Triangle,
    Saw,
}

pub fn default_pitch_bend_ranges() -> [f32; 16] {
    [2.0; 16]
}

/// Authoritative take-level MIDI content.
///
/// Note `start_sec` / `end_sec` are take source-domain seconds; overlap (polyphony) is
/// allowed. `length_sec` is the total content length, so an empty MIDI item can still loop/trim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiTakeData {
    /// Pitch-source state (switch + rules): a derivation rule, not content.
    ///
    /// Not part of content_hash: changing the source channel/switch changes no note, so the
    /// undo stack must not see a content change (see refresh_hash).
    #[serde(default, skip_serializing_if = "PitchSourceState::is_default")]
    pub pitch_source: PitchSourceState,

    /// Where this take's pitch line comes from (provenance; not used in flattening). See
    /// [`PitchSourceTarget`].
    ///
    /// Kept while the source is off, like the options; `pitch_reference()` shows it only while on.
    #[serde(default, skip_serializing_if = "PitchSourceTarget::is_own")]
    pub pitch_target: PitchSourceTarget,

    /// Legacy migration: a read `role` is folded into `pitch_source`, then cleared; never saved.
    #[serde(default, skip_serializing, rename = "role")]
    pub legacy_role: Option<MidiTakeRole>,

    /// Legacy migration: the old `pitch_reference` options (including `Channel(n)`).
    #[serde(default, skip_serializing, rename = "pitch_reference")]
    pub legacy_pitch_reference: Option<LegacyPitchReferenceOptions>,

    #[serde(default)]
    pub notes: Vec<MidiNoteEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expression: Vec<MidiExpressionEvent>,
    #[serde(default)]
    pub length_sec: f64,
    #[serde(default)]
    pub source_bpm: f64,
    #[serde(default)]
    pub ticks_per_beat: u16,
    #[serde(default = "default_pitch_bend_ranges")]
    pub pitch_bend_ranges: [f32; 16],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tempo_map: Vec<MidiTempoEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_signatures: Vec<MidiTimeSignatureEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_signatures: Vec<MidiKeySignatureEvent>,
    #[serde(default)]
    pub name: String,
    /// Path of the MIDI source file that produced this content (only for file imports).
    /// Belongs to the content, not the clip: "split by track" must re-read the original file
    /// and copy/take switching must carry it. Clipboard sources keep an empty string.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_path: String,
    /// Runtime cache key; not saved. Recomputed after load by [`Self::refresh_hash`].
    #[serde(default, skip_serializing)]
    pub content_hash: String,
    /// Audition settings. Orthogonal to the pitch source: becoming a source does not mute audition.
    #[serde(default)]
    pub preview: MidiPreviewSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiTempoEvent {
    pub time_sec: f64,
    pub bpm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiTimeSignatureEvent {
    pub time_sec: f64,
    pub numerator: u32,
    pub denominator: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiKeySignatureEvent {
    pub time_sec: f64,
    pub sharps_flats: i8,
    #[serde(default)]
    pub minor: bool,
}

impl MidiTakeData {
    /// Migrates from legacy pitch-reference notes. Old data has no "source" notion, so it is
    /// always a pitch source.
    pub fn from_legacy_notes(notes: Vec<MidiNoteEvent>, fill_gaps: bool, name: String) -> Self {
        let length_sec = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
        Self {
            pitch_source: PitchSourceState::enabled_with(PitchSourceOptions {
                fill_gaps,
                ..PitchSourceOptions::default()
            }),
            pitch_target: PitchSourceTarget::default(),
            legacy_role: None,
            legacy_pitch_reference: None,
            notes,
            expression: Vec::new(),
            length_sec,
            source_bpm: 0.0,
            ticks_per_beat: 0,
            pitch_bend_ranges: default_pitch_bend_ranges(),
            tempo_map: Vec::new(),
            time_signatures: Vec::new(),
            key_signatures: Vec::new(),
            name,
            source_path: String::new(),
            content_hash: String::new(),
            preview: MidiPreviewSettings {
                enabled: false,
                ..MidiPreviewSettings::default()
            },
        }
    }

    pub fn new_midi_take(notes: Vec<MidiNoteEvent>, length_sec: f64, name: String) -> Self {
        let mut data = Self {
            pitch_source: PitchSourceState::default(),
            notes,
            length_sec,
            name,
            ..Default::default()
        };
        data.normalize();
        data.refresh_hash();
        data
    }

    /// Whether this take is a pitch source (the only criterion of I20). Looks only at
    /// `enabled`: rules are kept after disabling (see PitchSourceState).
    pub fn has_pitch_source(&self) -> bool {
        self.pitch_source.enabled
    }

    /// Plain note content, not a source (read by the legacy two-state entry).
    pub fn is_pure_midi_take(&self) -> bool {
        !self.pitch_source.enabled
    }

    /// Whether the pitch line comes from another clip (standalone app "from MIDI clip").
    /// Separate from `has_pitch_source`: "is it a source" and "where do the notes come from"
    /// are different questions; the plugin only has the former.
    pub fn pitch_reference(&self) -> Option<&PitchSourceTarget> {
        if !self.pitch_source.enabled {
            return None;
        }
        (!self.pitch_target.is_own()).then_some(&self.pitch_target)
    }

    /// The take's content length (also the loop period, source-domain seconds):
    /// `max(explicit length, last note end, last controller event, 0)`. It may exceed the
    /// content (trailing silence / loop padding) but never be shorter. [`Self::normalize`]
    /// writes the result back to length_sec, so the invariant has one write entry. The
    /// frontend `resolveTakeLength` (features/midiEditor/takeLength.ts) mirrors it.
    pub fn effective_length_sec(&self) -> f64 {
        let explicit = if self.length_sec.is_finite() {
            self.length_sec
        } else {
            0.0
        };
        let last_note_end = self
            .notes
            .iter()
            .map(|n| n.end_sec)
            .filter(|end| end.is_finite())
            .fold(0.0f64, f64::max);
        let last_expression = self
            .expression
            .iter()
            .map(|event| event.time_sec)
            .filter(|time| time.is_finite())
            .fold(0.0f64, f64::max);
        // All inputs are already finite (non-finite explicit values become 0; note ends and
        // controller times pass is_finite first), so this equals max(0.0) then min(upper bound).
        explicit
            .max(last_note_end)
            .max(last_expression)
            .clamp(0.0, MIDI_TAKE_MAX_SEC)
    }

    /// The legacy compatibility mirror may only carry a pitch source; plain MIDI Takes must
    /// return empty explicitly.
    pub fn legacy_mirror_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        if self.has_pitch_source() {
            Some(self.baked_notes())
        } else {
            None
        }
    }

    /// Normalizes all times/pitches/velocities into valid, stably sorted data; bad events are
    /// dropped. Also performs the one-time legacy migration: `role` / `pitch_reference` are
    /// folded into `pitch_source` and cleared, so project files upgrade one way only.
    pub fn normalize(&mut self) {
        self.migrate_legacy_pitch_source();
        // `pitch_target` stays while the source is off (`pitch_reference()` hides it), so turning
        // it on again still shows "taken from X". It is cleared only when the source clip or take
        // is gone (`TimelineState::project_pitch_references`) or on a new attach.
        self.notes.retain(|n| {
            n.start_sec.is_finite()
                && n.end_sec.is_finite()
                && n.start_sec >= 0.0
                && n.end_sec > n.start_sec
                && n.note.is_finite()
                && (0.0..=127.0).contains(&n.note)
                && n.channel < 16
                && n.velocity <= 127
        });
        for note in &mut self.notes {
            note.end_sec = note.end_sec.max(note.start_sec + 1e-6);
        }
        self.notes.sort_by(|a, b| {
            a.start_sec
                .total_cmp(&b.start_sec)
                .then_with(|| a.note.total_cmp(&b.note))
                .then_with(|| a.channel.cmp(&b.channel))
        });
        self.expression.retain(|event| {
            event.time_sec.is_finite()
                && event.time_sec >= 0.0
                // Physical upper bound: events beyond 24 hours are bad data (the frontend clamps
                // to the same number).
                && event.time_sec <= MIDI_TAKE_MAX_SEC
                && match &event.kind {
                    MidiExpressionKind::PitchBend { channel, value } => {
                        *channel < 16 && (-8192..=8191).contains(value)
                    }
                    MidiExpressionKind::ControlChange {
                        channel,
                        controller,
                        value,
                    } => *channel < 16 && *controller <= 127 && *value <= 127,
                    MidiExpressionKind::ProgramChange { channel, program } => {
                        *channel < 16 && *program <= 127
                    }
                    MidiExpressionKind::ChannelAftertouch { channel, value } => {
                        *channel < 16 && *value <= 127
                    }
                    MidiExpressionKind::PolyAftertouch {
                        channel,
                        key,
                        value,
                    } => *channel < 16 && *key <= 127 && *value <= 127,
                    MidiExpressionKind::SysEx { .. }
                    | MidiExpressionKind::Meta { .. }
                    | MidiExpressionKind::Raw { .. } => true,
                }
        });
        self.expression
            .sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
        self.length_sec = self.effective_length_sec();
        for range in &mut self.pitch_bend_ranges {
            if !range.is_finite() || *range <= 0.0 || *range > 96.0 {
                *range = 2.0;
            }
        }
        if !self.source_bpm.is_finite() || self.source_bpm <= 0.0 {
            self.source_bpm = 0.0;
        }
        if self.name.is_empty() {
            self.name = "MIDI".to_string();
        }
    }

    /// Folds legacy `role` / `pitch_reference` into `pitch_source`, then clears the old fields.
    fn migrate_legacy_pitch_source(&mut self) {
        let legacy_role = self.legacy_role.take();
        let legacy = self.legacy_pitch_reference.take();
        if self.pitch_source.enabled {
            return;
        }
        if !matches!(legacy_role, Some(MidiTakeRole::PitchReference)) {
            return;
        }
        self.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions {
            channels: legacy
                .as_ref()
                .map(|options| match options.flatten {
                    MidiFlattenModeLegacy::Channel(n) => 1u16 << n.min(15),
                    _ => default_pitch_source_channels(),
                })
                .unwrap_or_else(default_pitch_source_channels),
            flatten: legacy
                .as_ref()
                .map(|options| match options.flatten {
                    MidiFlattenModeLegacy::Lowest => MidiFlattenMode::Lowest,
                    _ => MidiFlattenMode::Highest,
                })
                .unwrap_or_default(),
            fill_gaps: legacy
                .as_ref()
                .map(|options| options.fill_gaps)
                .unwrap_or(false),
        });
    }

    /// Recomputes the content hash (notes + expression + length + tempo/time/key signature).
    /// Excludes `pitch_source`: derivation rules are not content.
    pub fn refresh_hash(&mut self) {
        let canonical = serde_json::json!({
            "notes": self.notes,
            "expression": self.expression,
            "length_sec": self.length_sec,
            "source_bpm": self.source_bpm,
            "ticks_per_beat": self.ticks_per_beat,
            "tempo_map": self.tempo_map,
            "time_signatures": self.time_signatures,
            "key_signatures": self.key_signatures,
        });
        let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
        self.content_hash = blake3::hash(&bytes).to_hex().to_string();
    }

    /// Bakes pitch bend into the notes and splits them into single-pitch events for the legacy
    /// pitch path. Notes store the nominal pitch; every consumer needing a pitch line (legacy
    /// mirror, parameter-editor baseline, source flattening) gets bent values from here.
    pub fn baked_notes(&self) -> Vec<MidiNoteEvent> {
        if !self
            .expression
            .iter()
            .any(|event| matches!(event.kind, MidiExpressionKind::PitchBend { .. }))
        {
            return self.notes.clone();
        }
        let mut out = Vec::new();
        for note in &self.notes {
            let channel = note.channel.min(15);
            let range = self.pitch_bend_ranges[channel as usize];
            let mut points: Vec<(f64, f32)> = self
                .expression
                .iter()
                .filter_map(|event| match event.kind {
                    MidiExpressionKind::PitchBend {
                        channel: event_channel,
                        value,
                    } if event_channel == channel
                        && event.time_sec <= note.end_sec
                        && event.time_sec > note.start_sec =>
                    {
                        Some((
                            event.time_sec,
                            (value as f32 / 8192.0 * range).clamp(-96.0, 96.0),
                        ))
                    }
                    _ => None,
                })
                .collect();
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut cursor = note.start_sec;
            let mut bend = self
                .expression
                .iter()
                .filter(|event| event.time_sec <= note.start_sec)
                .filter_map(|event| match event.kind {
                    MidiExpressionKind::PitchBend {
                        channel: event_channel,
                        value,
                    } if event_channel == channel => {
                        Some((value as f32 / 8192.0 * range).clamp(-96.0, 96.0))
                    }
                    _ => None,
                })
                // Last match in reverse: `next_back` jumps in from the tail, `last` would scan the
                // whole iterator (called once per note).
                .next_back()
                .unwrap_or(0.0);
            for (time, next_bend) in points {
                if time > cursor + 1e-9 {
                    out.push(MidiNoteEvent {
                        start_sec: cursor,
                        end_sec: time,
                        note: (note.note + bend).clamp(0.0, 127.0),
                        velocity: note.velocity,
                        channel,
                        muted: note.muted,
                        release_velocity: note.release_velocity,
                    });
                }
                cursor = time;
                bend = next_bend;
            }
            if note.end_sec > cursor + 1e-9 {
                out.push(MidiNoteEvent {
                    start_sec: cursor,
                    end_sec: note.end_sec,
                    note: (note.note + bend).clamp(0.0, 127.0),
                    velocity: note.velocity,
                    channel,
                    muted: note.muted,
                    release_velocity: note.release_velocity,
                });
            }
        }
        out.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
        out
    }

    /// Scales all times by a factor (BPM mode / project BPM alignment).
    pub fn scale_time(&mut self, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        for note in &mut self.notes {
            note.start_sec *= factor;
            note.end_sec *= factor;
        }
        for event in &mut self.expression {
            event.time_sec *= factor;
        }
        for event in &mut self.tempo_map {
            event.time_sec *= factor;
        }
        for event in &mut self.time_signatures {
            event.time_sec *= factor;
        }
        for event in &mut self.key_signatures {
            event.time_sec *= factor;
        }
        self.length_sec *= factor;
        self.refresh_hash();
    }

    /// Trims leading silence: subtracts the first note/event time from all events (never negative).
    pub fn trim_leading_silence(&mut self) {
        let first = self
            .notes
            .iter()
            .map(|note| note.start_sec)
            .chain(self.expression.iter().map(|event| event.time_sec))
            .fold(f64::INFINITY, f64::min);
        if !first.is_finite() {
            return;
        }
        let shift = |time: &mut f64| {
            *time = (*time - first).max(0.0);
        };
        for note in &mut self.notes {
            shift(&mut note.start_sec);
            shift(&mut note.end_sec);
        }
        for event in &mut self.expression {
            shift(&mut event.time_sec);
        }
        for event in &mut self.tempo_map {
            shift(&mut event.time_sec);
        }
        for event in &mut self.time_signatures {
            shift(&mut event.time_sec);
        }
        for event in &mut self.key_signatures {
            shift(&mut event.time_sec);
        }
        self.length_sec = (self.length_sec - first).max(0.0);
        self.refresh_hash();
    }

    /// Merges another track's MIDI content into this Take (multi-track merge); keeps channels
    /// and expression.
    pub fn merge_from(&mut self, other: &MidiTakeData, time_offset_sec: f64) {
        // Tempo map, time/key signatures, PPQ and source BPM are file-global.
        // The first track merged into an empty take owns that metadata; later
        // tracks must not overwrite it. Without this, a merged import silently
        // lost its tempo map and exported with a fallback BPM.
        if self.notes.is_empty()
            && self.expression.is_empty()
            && self.source_bpm <= 0.0
            && self.ticks_per_beat == 0
            && self.tempo_map.is_empty()
            && self.time_signatures.is_empty()
            && self.key_signatures.is_empty()
        {
            self.source_bpm = other.source_bpm;
            self.ticks_per_beat = other.ticks_per_beat;
            self.pitch_bend_ranges = other.pitch_bend_ranges;
            self.tempo_map = other.tempo_map.clone();
            self.time_signatures = other.time_signatures.clone();
            self.key_signatures = other.key_signatures.clone();
        }
        for note in &other.notes {
            let mut note = *note;
            note.start_sec += time_offset_sec;
            note.end_sec += time_offset_sec;
            self.notes.push(note);
        }
        for event in &other.expression {
            let mut event = event.clone();
            event.time_sec += time_offset_sec;
            self.expression.push(event);
        }
        self.length_sec = self
            .length_sec
            .max(other.effective_length_sec() + time_offset_sec);
        self.normalize();
        self.refresh_hash();
    }

    /// This take's derived line (`None` = not a pitch source).
    pub fn pitch_source_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        if !self.pitch_source.enabled {
            return None;
        }
        Some(self.flatten_with(self.pitch_source.options))
    }

    /// Flattens by the given rules. The only flatten implementation (I20). Differences from the
    /// old one are equivalent simplifications: mute and channel filtering happen once before
    /// the sweep, and `Channel(n)` means "only bit n in the mask" (migration keeps old data
    /// equivalent). See docs page for the sweep-line rationale.
    pub fn flatten_with(&self, options: PitchSourceOptions) -> Vec<MidiNoteEvent> {
        let source: Vec<MidiNoteEvent> = self
            .baked_notes()
            .into_iter()
            .filter(|note| !note.muted)
            .filter(|note| options.channel_enabled(note.channel))
            .collect();
        if source.is_empty() {
            return Vec::new();
        }
        // Sweep line, O(n log n) instead of O(n^2); must match the old implementation bit for bit
        // (tie-breaking by (pitch, source index)). Rationale: docs page.
        let mut times: Vec<f64> = Vec::with_capacity(source.len() * 2);
        for note in &source {
            times.push(note.start_sec);
            times.push(note.end_sec);
        }
        times.sort_by(f64::total_cmp);
        // Dedup must match `Vec::dedup_by` bit for bit: compare the current element with the last
        // kept one (not the previous element), tolerance 1e-9.
        let mut bounds: Vec<f64> = Vec::with_capacity(times.len());
        for time in times {
            let same_as_last = bounds
                .last()
                .is_some_and(|last| (time - *last).abs() <= 1e-9);
            if !same_as_last {
                bounds.push(time);
            }
        }
        // Boundary index of each note's start/end (the first time of its equal run, always <= it).
        let bound_index = |time: f64| -> usize {
            bounds
                .partition_point(|bound| *bound <= time)
                .saturating_sub(1)
        };
        let mut starts_at: Vec<Vec<usize>> = vec![Vec::new(); bounds.len()];
        let mut stops_at: Vec<Vec<usize>> = vec![Vec::new(); bounds.len()];
        for (index, note) in source.iter().enumerate() {
            starts_at[bound_index(note.start_sec)].push(index);
            stops_at[bound_index(note.end_sec)].push(index);
        }
        let mut active: std::collections::BTreeSet<(u32, usize)> =
            std::collections::BTreeSet::new();
        let mut out: Vec<MidiNoteEvent> = Vec::new();
        for index in 0..bounds.len() {
            for note_index in &stops_at[index] {
                active.remove(&(pitch_order_key(source[*note_index].note), *note_index));
            }
            for note_index in &starts_at[index] {
                active.insert((pitch_order_key(source[*note_index].note), *note_index));
            }
            let Some(end) = bounds.get(index + 1).copied() else {
                break;
            };
            let start = bounds[index];
            if end <= start + 1e-9 {
                continue;
            }
            let selected = match options.flatten {
                MidiFlattenMode::Lowest => active.iter().next().copied(),
                MidiFlattenMode::Highest => active.iter().next_back().copied(),
            };
            let Some((_, selected_index)) = selected else {
                continue;
            };
            let selected = &source[selected_index];
            if let Some(last) = out.last_mut() {
                if last.channel == selected.channel
                    && (last.end_sec - start).abs() <= 1e-6
                    && (last.note - selected.note).abs() <= 1e-6
                {
                    last.end_sec = end;
                    continue;
                }
            }
            out.push(MidiNoteEvent {
                start_sec: start,
                end_sec: end,
                note: selected.note,
                velocity: selected.velocity,
                channel: selected.channel,
                muted: false,
                release_velocity: selected.release_velocity,
            });
        }
        out
    }
}

impl Default for MidiTakeData {
    fn default() -> Self {
        Self {
            pitch_source: PitchSourceState::default(),
            pitch_target: PitchSourceTarget::default(),
            legacy_role: None,
            legacy_pitch_reference: None,
            notes: Vec::new(),
            expression: Vec::new(),
            length_sec: 0.0,
            source_bpm: 0.0,
            ticks_per_beat: 0,
            pitch_bend_ranges: default_pitch_bend_ranges(),
            tempo_map: Vec::new(),
            time_signatures: Vec::new(),
            key_signatures: Vec::new(),
            name: "MIDI".to_string(),
            source_path: String::new(),
            content_hash: String::new(),
            preview: MidiPreviewSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests;

/// Cross-language parity: the frontend derived row (`features/midiEditor/pitchRow.ts`) must
/// equal the audio-side `flatten_with` segment by segment. Fixtures live in
/// `frontend/tests/fixtures` (see docs page).
#[cfg(test)]
mod parity {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Fixture {
        name: String,
        notes: Vec<MidiNoteEvent>,
        #[serde(default)]
        expression: Vec<MidiExpressionEvent>,
        #[serde(default = "default_pitch_bend_ranges")]
        pitch_bend_ranges: [f32; 16],
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        options: PitchSourceOptions,
        expected: Vec<ExpectedSegment>,
    }

    #[derive(Deserialize)]
    struct ExpectedSegment {
        start_sec: f64,
        end_sec: f64,
        note: f32,
        velocity: u8,
        channel: u8,
    }

    fn fixture_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("frontend")
            .join("tests")
            .join("fixtures")
            .join("pitch-row")
    }

    /// Compares fixtures segment by segment (tolerance 1e-6, same as the TS side).
    #[test]
    fn the_display_projection_matches_the_audio_projection() {
        let dir = fixture_dir();
        let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|error| panic!("夹具目录不可读 {}: {error}", dir.display()))
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        paths.sort();
        assert!(paths.len() >= 10, "夹具太少：{}", paths.len());
        let mut checked = 0usize;
        for path in paths {
            let text = std::fs::read_to_string(&path).unwrap();
            let fixture: Fixture = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let length = fixture
                .notes
                .iter()
                .map(|note| note.end_sec)
                .fold(0.0f64, f64::max);
            let mut data =
                MidiTakeData::new_midi_take(fixture.notes, length.max(1.0), fixture.name.clone());
            data.expression = fixture.expression;
            data.pitch_bend_ranges = fixture.pitch_bend_ranges;
            for (index, case) in fixture.cases.iter().enumerate() {
                let actual = data.flatten_with(case.options);
                assert_eq!(
                    actual.len(),
                    case.expected.len(),
                    "{} 用例 {}：段数不同",
                    fixture.name,
                    index + 1
                );
                for (at, expected) in case.expected.iter().enumerate() {
                    let got = &actual[at];
                    let label = format!("{} 用例 {} 段 {}", fixture.name, index + 1, at);
                    assert!(
                        (got.start_sec - expected.start_sec).abs() <= 1e-6,
                        "{label}：起点 {} != {}",
                        got.start_sec,
                        expected.start_sec
                    );
                    assert!(
                        (got.end_sec - expected.end_sec).abs() <= 1e-6,
                        "{label}：终点 {} != {}",
                        got.end_sec,
                        expected.end_sec
                    );
                    assert!(
                        (got.note - expected.note).abs() <= 1e-6,
                        "{label}：音高 {} != {}",
                        got.note,
                        expected.note
                    );
                    assert_eq!(got.velocity, expected.velocity, "{label}：力度");
                    assert_eq!(got.channel, expected.channel, "{label}：通道");
                }
                checked += 1;
            }
        }
        assert!(checked >= 10, "用例太少：{checked}");
    }

    /// Turning the pitch source off only flips `enabled`: options and provenance come back.
    #[test]
    fn disabling_a_pitch_source_keeps_its_options_and_provenance() {
        let mut data = MidiTakeData::new_midi_take(
            vec![MidiNoteEvent {
                start_sec: 0.0,
                end_sec: 1.0,
                note: 60.0,
                velocity: 100,
                channel: 0,
                muted: false,
                release_velocity: 0,
            }],
            1.0,
            "x".into(),
        );
        data.pitch_source = PitchSourceState::enabled_with(PitchSourceOptions {
            channels: 1 << 2,
            flatten: MidiFlattenMode::Lowest,
            fill_gaps: true,
        });
        data.pitch_target = PitchSourceTarget::Clip {
            clip_id: "source-clip".into(),
            take_id: Some("source-take".into()),
        };
        let options = data.pitch_source.options;

        data.pitch_source.enabled = false;
        data.normalize();
        assert!(!data.pitch_source.enabled);
        assert_eq!(data.pitch_source.options, options, "关闭不得丢掉规则");
        assert_eq!(
            data.pitch_target,
            PitchSourceTarget::Clip {
                clip_id: "source-clip".into(),
                take_id: Some("source-take".into()),
            },
            "关闭不得丢掉出处"
        );
        assert!(data.pitch_reference().is_none(), "关闭时界面不显示取自");

        data.pitch_source.enabled = true;
        data.normalize();
        assert_eq!(
            data.pitch_reference().and_then(|target| target.clip_id()),
            Some("source-clip"),
            "重开之后「取自」必须回来"
        );
    }
}
