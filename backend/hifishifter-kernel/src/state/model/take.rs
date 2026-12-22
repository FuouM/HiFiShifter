//! `ClipTake`: a clip's content layer, its identity and MIDI content kind.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::MidiTakeData;
use crate::models::PitchRange;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Take-level stretch markers (phase 1: persistence / import-export only; engine use later).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipStretchMarker {
    pub offset_sec: f64,
    pub position_sec: f64,
    pub velocity_change: f64,
}

/// Take-level envelope set (phase 1: structure reserved only; curves bind per take).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipTakeEnvelopeSet {
    pub frame_period_ms: f64,
    pub curves: BTreeMap<String, Vec<f32>>,
}

/// The **single identity** of a piece of media content. A value object so every cache key is
/// computed from one identity instead of three view-dependent `Clip` fields (analysis and
/// render views rewrite `source_path` differently, so write-under-key-A / read-under-key-B
/// misses). Constructed only where content is published (ARA assembly, Capture publish, file
/// import) and then flows with the clip. See docs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClipContentIdentity {
    /// Stable content id: `ara://{source persistentID}` / `capture://{take}` / `file://{path}`.
    /// **Stable across sessions** and independent of whether PCM is available this round.
    token: String,
}

impl ClipContentIdentity {
    /// `source_id` is `AudioSource.persistentID` (**not** a file path).
    pub fn for_ara_source(source_id: &str) -> Self {
        Self {
            token: format!("ara://{source_id}"),
        }
    }

    pub fn for_capture(take_id: &str) -> Self {
        Self {
            token: format!("capture://{take_id}"),
        }
    }

    pub fn for_file(path: &str) -> Self {
        Self {
            token: format!("file://{path}"),
        }
    }

    pub fn from_published_token(token: &str) -> Self {
        Self {
            token: token.to_owned(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn file_path(&self) -> Option<&str> {
        self.token.strip_prefix("file://")
    }
}

/// A clip's content layer (REAPER / VEGAS take). The sole authority for media fields on disk;
/// the same-named `Clip` fields are the active take's in-memory projection, materialized by
/// `normalize_takes()` and omitted on save via `#[serde(skip_serializing)]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipTake {
    pub id: String,
    #[serde(default)]
    pub name: String,

    /// Take-level volume multiplier (REAPER TAKEVOLPAN[0]; legacy Clip.gain migrates here).
    #[serde(default = "default_gain")]
    pub gain: f32,

    // Media reference and metadata.
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path_relative: Option<String>,
    #[serde(default)]
    pub duration_sec: Option<f64>,
    #[serde(default)]
    pub duration_frames: Option<u64>,
    #[serde(default)]
    pub source_sample_rate: Option<u32>,
    /// Source-file content fingerprint (persisted; for external-change detection and rematching).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file_fingerprint: Option<u64>,
    /// Runtime file metadata (not persisted) for external-change detection in this session.
    #[serde(skip)]
    pub source_file_mtime: Option<u64>,
    #[serde(skip)]
    pub source_file_size: Option<u64>,
    /// Cross-session stable token given by the **publisher** (`capture://{take}`, the ARA
    /// `persistentID`, `file://{path}`); when absent the key falls back to `source_path` + file
    /// metadata. See docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,

    /// Content identity (authoritative; see [`ClipContentIdentity`]), the structured superset
    /// of `content_id`; both are written by the same publish points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_identity: Option<ClipContentIdentity>,

    /// Waveform preview / pitch range cache (cleared by `prepare_timeline_for_project_save`).
    #[serde(default)]
    pub waveform_preview: Option<Vec<f32>>,
    #[serde(default)]
    pub pitch_range: Option<PitchRange>,

    // Content edit parameters.
    #[serde(alias = "trim_start_sec", default)]
    pub source_start_sec: f64,
    #[serde(alias = "trim_end_sec", default)]
    pub source_end_sec: f64,
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f32,
    #[serde(default)]
    pub reversed: bool,
    #[serde(default)]
    pub loop_enabled: bool,

    /// Channel mode 0..=4 (REAPER `CHANMODE`: normal, swap L/R, mono mix, left, right); see
    /// [`crate::channel_mode`]. Out-of-range values normalize to 0 at load.
    #[serde(default)]
    pub channel_mode: i32,
    /// Source channel count (header probe on import; `None` = unknown, backfilled at render time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_channels: Option<u16>,
    /// Channel decision record: `None` = undecided / invalidated (auto scan may rewrite);
    /// [`crate::channel_decision::ORIGIN_USER`] = the user decided (auto scan never touches it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_decision: Option<crate::channel_decision::ChannelDecisionRecord>,

    // MIDI content (when there is no audio source).
    /// Pitch line: note events (content layer of pitch-reference / MIDI blocks).
    ///
    /// **Invariant PN: notes are the take's media content, in source-domain coordinates.**
    /// They span `[0, D)` with `D = clip_take_media_duration_sec(take)` (max note end for a pure
    /// pitch reference); the visible part is selected by the same consumption window
    /// `[source_start_sec, source_end_sec)` as the audio. So **no split / trim / stretch may
    /// rewrite notes**, only windows; every note-writing path must write source-domain
    /// coordinates (see `remap_midi_note_times` and `midi_remap_context`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub midi_fill_gaps: bool,

    /// The **authority** for MIDI content; `None` = audio take (or legacy pitch-reference
    /// mirror). `midi_note_data` is only the compatibility mirror for role=PitchReference; all
    /// writes must go through `set_midi_take` / `set_pitch_reference_notes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_take: Option<MidiTakeData>,

    /// Source-domain syllable boundary estimate: a recomputable cache that must still survive
    /// save (users' manual merges reference its syllable ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_analysis: Option<crate::pitch_analysis::TakeSyllableAnalysis>,

    /// GAME initial segmentation baseline (source-domain snapshot): written on the first GAME
    /// success and changed only by an explicit refresh, so "restore GAME segments" survives
    /// reanalysis (unlike `syllable_analysis`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_block_baseline: Option<crate::param_blocks::GameBlockBaseline>,

    // Take-level stretch markers / envelopes (reserved; consumed from phase 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stretch_markers: Vec<ClipStretchMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelopes: Option<ClipTakeEnvelopeSet>,
}

/// The MIDI **content kind** of a clip / take. Not a "role": roles are exclusive, yet "this
/// bass is both MIDI I edit and the source of the vocal pitch line" is the most common need,
/// so the pitch source is an **optional derivation** on `MidiTakeData::pitch_source` and only
/// "has MIDI content or not" remains here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiContentKind {
    /// Has authoritative MIDI content (editable, auditionable, exportable).
    MidiTake,
    /// Only the legacy `midi_note_data` mirror (a pre-migration pure pitch-reference block).
    PitchReference,
}

impl ClipTake {
    /// Whether the take **acts as a pitch source** overriding the original voice (the sole I20
    /// criterion). Legacy data (only `midi_note_data`, no `midi_take`) counts as a source; a
    /// new MIDI take only when `pitch_source.is_some()`.
    pub fn has_pitch_source(&self) -> bool {
        match self.midi_take.as_ref() {
            Some(data) => data.has_pitch_source(),
            None => self.midi_note_data.is_some(),
        }
    }

    /// Whether the take has authoritative MIDI content (orthogonal to "is a source").
    pub fn is_midi_take(&self) -> bool {
        self.midi_take.is_some()
    }

    pub fn midi_content_kind(&self) -> Option<MidiContentKind> {
        self.midi_take
            .as_ref()
            .map(|_| MidiContentKind::MidiTake)
            .or_else(|| {
                self.midi_note_data
                    .as_ref()
                    .map(|_| MidiContentKind::PitchReference)
            })
    }

    pub fn midi_content(&self) -> Option<&MidiTakeData> {
        self.midi_take.as_ref()
    }

    /// Derived pitch-source line: only for takes acting as a source, flattened per its options.
    pub fn pitch_source_notes(&self) -> Option<Vec<MidiNoteEvent>> {
        if let Some(data) = self.midi_take.as_ref() {
            return data.pitch_source_notes();
        }
        self.midi_note_data.clone()
    }

    /// Notes for timeline / piano-roll display: role-independent, polyphony kept.
    pub fn midi_display_notes(&self) -> Option<&[MidiNoteEvent]> {
        self.midi_take
            .as_ref()
            .map(|data| data.notes.as_slice())
            .or(self.midi_note_data.as_deref())
    }

    pub fn midi_content_length_sec(&self) -> Option<f64> {
        self.midi_take
            .as_ref()
            .map(MidiTakeData::effective_length_sec)
            .filter(|length| length.is_finite() && *length > 1e-9)
            .or_else(|| {
                self.midi_note_data.as_ref().and_then(|notes| {
                    let end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
                    (end.is_finite() && end > 0.0).then_some(end)
                })
            })
    }

    /// Reconciles the authoritative MIDI content and the legacy mirror into one consistent
    /// state: no `midi_take` + mirror present => migrate to `role=PitchReference`;
    /// `role=PitchReference` => write the mirror back (old assembly paths still read it);
    /// `role=MidiTake` => clear the mirror so old versions see no "wrong pitch override".
    pub fn normalize_midi_take(&mut self) {
        if let Some(mut data) = self.midi_take.take() {
            data.normalize();
            if data.content_hash.is_empty() {
                data.refresh_hash();
            }
            self.midi_take = Some(data);
        } else if let Some(notes) = self.midi_note_data.clone() {
            self.midi_take = Some(MidiTakeData::from_legacy_notes(
                notes,
                self.midi_fill_gaps,
                self.name.clone(),
            ));
        }
        self.sync_legacy_midi_mirror();
    }

    /// Writes the compatibility mirror; only this and `set_midi_take` may change these fields.
    pub fn sync_legacy_midi_mirror(&mut self) {
        match self.midi_take.as_ref() {
            Some(data) if data.has_pitch_source() => {
                self.midi_note_data = data.legacy_mirror_notes();
                self.midi_fill_gaps = data.pitch_source.options.fill_gaps;
            }
            Some(_) => {
                self.midi_note_data = None;
                self.midi_fill_gaps = false;
            }
            None => {}
        }
    }

    pub fn set_midi_take(&mut self, mut data: MidiTakeData) {
        data.normalize();
        data.refresh_hash();
        let content_length = data.effective_length_sec();
        /*
         * Take the old content length before overwriting: `source_end_sec` is either a derived
         * projection (equal to the old content length) or an explicit window (Slip / reverse /
         * loop anchors, no longer equal). Only the first follows a length change; the test is
         * "old source_end == old content length". Without it, a length change from 4 s to 8 s
         * leaves the window at 4 s and notes and sound misalign (docs).
         */
        let previous_length = self
            .midi_take
            .as_ref()
            .map(MidiTakeData::effective_length_sec);
        let source_end_was_derived = previous_length
            .map(|length| (self.source_end_sec - length).abs() <= 1e-9)
            .unwrap_or(false);
        self.midi_take = Some(data);
        // A pure MIDI take's duration_sec is a projection of the content length (same source
        // as midi_take.length_sec, read by the loop period and the frontend); pitch-reference /
        // conversion paths with source media keep their audio metadata.
        if self.source_path.is_none() && content_length.is_finite() && content_length > 0.0 {
            self.duration_sec = Some(content_length);
            self.duration_frames = None;
            self.source_sample_rate = None;
            /*
             * A pure MIDI take's source-domain end defaults to the content length (a stale 0 or
             * old item length would fold the reversed-loop phase). Fill it only when the window
             * is **empty**: Slip / reverse / loop anchors are written explicitly by edit
             * commands, and overwriting them makes the window jump after editing one note.
             * Same "one writer for the source window" rule as `slipWindow.derivesSourceEnd`.
             */
            if source_end_was_derived
                || !self.source_end_sec.is_finite()
                || self.source_end_sec.abs() <= 1e-9
            {
                self.source_end_sec = content_length;
            }
        }
        self.sync_legacy_midi_mirror();
    }

    pub fn clear_midi_take(&mut self) {
        self.midi_take = None;
        self.midi_note_data = None;
        self.midi_fill_gaps = false;
    }

    pub fn set_pitch_reference_notes(&mut self, notes: Vec<MidiNoteEvent>, fill_gaps: bool) {
        let data = MidiTakeData::from_legacy_notes(notes, fill_gaps, self.name.clone());
        self.set_midi_take(data);
    }
}
impl ClipTake {
    /// Builds a take from a clip's active-take projection. With empty `takes` (legacy / new
    /// flat clip) `clip.playback_rate` is the take's rate; otherwise it is the Item x Take
    /// effective rate, divided by the Item rate to recover the take's own rate.
    pub fn from_clip(clip: &Clip) -> Self {
        let playback_rate = if clip.takes.is_empty() {
            clip.playback_rate
        } else {
            let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6
            {
                clip.clip_playback_rate
            } else {
                1.0
            };
            clip.playback_rate / clip_rate
        };
        Self {
            id: format!("{}_take_1", clip.id),
            name: if clip.takes.is_empty() {
                clip.name.clone()
            } else {
                clip.active_take().name.clone()
            },
            gain: crate::gain::clamp_take_gain(clip.gain),
            source_path: clip.source_path.clone(),
            source_path_relative: clip.source_path_relative.clone(),
            duration_sec: clip.duration_sec,
            duration_frames: clip.duration_frames,
            source_sample_rate: clip.source_sample_rate,
            content_id: clip.content_id.clone(),
            content_identity: clip.content_identity.clone(),
            source_file_fingerprint: clip.source_file_fingerprint,
            source_file_mtime: clip.source_file_mtime,
            source_file_size: clip.source_file_size,
            waveform_preview: clip.waveform_preview.clone(),
            pitch_range: clip.pitch_range.clone(),
            source_start_sec: clip.source_start_sec,
            source_end_sec: clip.source_end_sec,
            playback_rate,
            reversed: clip.reversed,
            loop_enabled: clip.loop_enabled,
            channel_mode: crate::channel_mode::TakeChannelMode::normalize_raw(clip.channel_mode),
            source_channels: clip.source_channels,
            // The projection has no decision record (take-authoritative, not a projectable
            // media field): `sync_take_from_flat` inherits the existing take's record.
            channel_decision: None,
            midi_note_data: clip.midi_note_data.clone(),
            midi_fill_gaps: clip.midi_fill_gaps,
            midi_take: clip.midi_take.clone(),
            syllable_analysis: None,
            game_block_baseline: None,
            stretch_markers: Vec::new(),
            envelopes: None,
        }
    }

    /// Writes this take's content into the clip's active-take projection;
    /// `Clip.playback_rate` always holds the Clip x Take effective rate.
    pub fn apply_to_clip(&self, clip: &mut Clip) {
        let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
            clip.clip_playback_rate
        } else {
            1.0
        };
        clip.gain = crate::gain::clamp_take_gain(self.gain);
        clip.source_path = self.source_path.clone();
        clip.source_path_relative = self.source_path_relative.clone();
        clip.duration_sec = self.duration_sec;
        clip.duration_frames = self.duration_frames;
        clip.source_sample_rate = self.source_sample_rate;
        clip.source_file_fingerprint = self.source_file_fingerprint;
        clip.source_file_mtime = self.source_file_mtime;
        clip.source_file_size = self.source_file_size;
        // Content identity follows the take: the analysis cache key reads it on the clip
        // (see `Clip::content_id`); unprojected it stays None and keys use private paths.
        clip.content_id = self.content_id.clone();
        // A take without identity must not erase a known one: old takes lack it while the flat
        // projection may hold one from `synthesize_content_identity`; overwriting would turn
        // the content key back to `None` (= no more analysis).
        let from_take = self.content_identity.clone();
        clip.content_identity = from_take.or_else(|| clip.content_identity.take());
        clip.waveform_preview = self.waveform_preview.clone();
        clip.pitch_range = self.pitch_range.clone();
        clip.source_start_sec = self.source_start_sec;
        clip.source_end_sec = self.source_end_sec;
        clip.playback_rate = clip_rate * self.playback_rate;
        clip.reversed = self.reversed;
        clip.loop_enabled = self.loop_enabled;
        clip.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(self.channel_mode);
        clip.source_channels = self.source_channels;
        clip.midi_note_data = self.midi_note_data.clone();
        clip.midi_fill_gaps = self.midi_fill_gaps;
        clip.midi_take = self.midi_take.clone();
    }
}
