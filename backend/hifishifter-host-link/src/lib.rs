//! Host link: the **workspace handoff** between a host project and the standalone App, carried by
//! plain files (manifest, content-addressed audio, edits, status).
//!
//! Design notes: docs/backend/hifishifter-host-link/lib.md

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod workspace;

pub use workspace::{AudioRef, LoadedAudio, Workspace, WorkspaceLock};

pub const FORMAT: &str = "hifishifter-link";
pub const EDIT_FORMAT: &str = "hifishifter-edit";
pub const STATUS_FORMAT: &str = "hifishifter-status";

/// Payload structure version. **There is only one version axis.**
///
/// A semantic change (a new required field, a changed meaning of an existing field) must increment
/// this value; a purely additive optional field does not need it.
pub const FORMAT_VERSION: u32 = 1;

pub const MANIFEST_FILE: &str = "manifest.hfslink";
pub const EDIT_FILE: &str = "edits.hfsedit";
pub const STATUS_FILE: &str = "status.hfslink";
pub const AUDIO_DIR: &str = "audio";
pub const TMP_DIR: &str = ".tmp";
pub const OPEN_MARK: &str = ".open";

/// Budget of the VST3 **component state**. Unrelated to the handoff: the component state is part of
/// the host archive and must stay small, while workspace audio is a disk file.
pub const MAX_COMPONENT_STATE: usize = 64 * 1024 * 1024;

/// The three states of **source audio** in a workspace. Valid geometry with temporarily missing
/// audio is a state that can be shown to the user, not an error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioState {
    /// Audio fully written into the workspace, digest verifiable. Self-contained: the workspace
    /// works wherever it is copied.
    #[default]
    Complete,
    /// **Geometry valid, audio missing for now** (host access not granted yet / still capturing /
    /// disk full). The consumer must keep the clip, leave the audio slot empty and show it, not
    /// fail the whole import or drop it silently.
    Partial,
    /// Only references a file of the host or the user, no copy into the workspace (4 minutes of
    /// stereo at 96 kHz is 184 MB). The workspace is then not self-contained, so the consumer must
    /// **mark it as an external reference** and warn that it breaks after a move.
    Extern,
}

impl AudioState {
    /// Whether [`SourceEntry::file`] must exist in this state.
    pub fn requires_file(self) -> bool {
        matches!(self, AudioState::Complete | AudioState::Extern)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Ara,
    Capture,
    Bridge,
}

impl SourceKind {
    /// How strict an admission policy the consumer should use. Decided by `source_kind`, not by
    /// capability bits: ARA geometry is host-owned, so an unreadable entry means our understanding
    /// is wrong and must not be hidden; a third-party bridge may simply have a buggy timeline.
    pub fn admission(self) -> Admission {
        match self {
            SourceKind::Ara => Admission::Strict,
            SourceKind::Capture | SourceKind::Bridge => Admission::Degrade,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            SourceKind::Ara => "ara",
            SourceKind::Capture => "capture",
            SourceKind::Bridge => "bridge",
        }
    }
}

/// What the producer declares it **really will do**. A capability bit that never tells the truth
/// is worse than none; realtime following of host playback is explicitly not done (plan section
/// 11.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Commit,
    GeometryWrite,
    Audio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Admission {
    #[default]
    Strict,
    Degrade,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Producer {
    pub implementation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Two **unrelated** generation counters: `edits` (HiFiShifter's own edit generation) and `model`
/// (the host model generation). Merged into one number they could not be told apart again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revisions {
    pub edits: u64,
    pub model: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceEntry {
    /// Stable source key; equals the clip's `source_path` in the timeline. Provided by the host
    /// (for ARA, the persistentID of the audio source).
    pub key: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
    pub state: AudioState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Digest of the audio content (see [`Workspace::write_audio`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One thing that **could not come in**; structured (id + reason) so the panel can say what was
/// skipped.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LossEntry {
    pub id: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkManifest {
    pub format: String,
    pub format_version: u32,
    /// Identity of this workspace: repeated exports of one handoff must agree. See [`link_id`].
    pub link_id: String,
    pub source_kind: SourceKind,
    pub host_label: String,
    pub created_unix_ms: u64,
    pub producer: Producer,
    /// Free JSON projection of `TimelineState` (the protocol crate does not depend on the kernel;
    /// the structure is guarded by [`FORMAT_VERSION`]).
    pub timeline: Value,
    /// Projection of the host-owned geometry **at export time** (a positive list), sent back to the
    /// producer unchanged at write-back for comparison. Opaque: the consumer must not interpret,
    /// modify or recompute it (a recompute would create false drift).
    pub host_geometry: Value,
    #[serde(default)]
    pub sources: Vec<SourceEntry>,
    #[serde(default)]
    pub granted: Vec<Capability>,
    pub revisions: Revisions,
    pub admission: Admission,
    /// Entry-by-entry degradation report. **Empty means nothing was dropped** (not "not checked").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub losses: Vec<LossEntry>,
    /// Read-only field diagnostics (renderer readiness, clip coverage and peaks), displayed by the
    /// App (plan section 10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Value>,
}

impl LinkManifest {
    pub fn grants(&self, capability: Capability) -> bool {
        self.granted.contains(&capability)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!("not a link manifest: {}", self.format));
        }
        if self.format_version != FORMAT_VERSION {
            return Err(format!(
                "link format {} does not match this build's {FORMAT_VERSION}",
                self.format_version
            ));
        }
        if self.link_id.trim().is_empty() {
            return Err("link manifest has no identity".into());
        }
        for source in &self.sources {
            if source.key.trim().is_empty() {
                return Err("source entry has no key".into());
            }
            if source.state.requires_file() && source.file.is_none() {
                return Err(format!(
                    "source {} carries audio but names no file",
                    source.key
                ));
            }
        }
        Ok(())
    }

    /// Source state counts, for direct display in the UI.
    pub fn audio_summary(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for source in &self.sources {
            match source.state {
                AudioState::Complete => counts.0 += 1,
                AudioState::Partial => counts.1 += 1,
                AudioState::Extern => counts.2 += 1,
            }
        }
        counts
    }

    pub fn clip_count(&self) -> usize {
        self.timeline
            .get("clips")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }

    pub fn track_count(&self) -> usize {
        self.timeline
            .get("tracks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

/// App -> host edit payload. Carries only what the receiving `EditState::merge` really reads
/// (`params_by_root_track` and 5 writable fields per track); sending something known to be
/// discarded is pure waste.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditManifest {
    pub format: String,
    pub format_version: u32,
    pub link_id: String,
    /// The producer generation the consumer **believed** at commit time; compared with the
    /// producer's current one => optimistic concurrency.
    pub base_revisions: Revisions,
    /// Projection of host-owned geometry when the consumer opened it (a positive list). The
    /// consumer hands in its reading and the criterion is computed on the producer side.
    pub host_geometry: Value,
    pub params: Value,
    pub tracks: Value,
}

impl EditManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.format != EDIT_FORMAT {
            return Err(format!("not an edit manifest: {}", self.format));
        }
        if self.format_version != FORMAT_VERSION {
            return Err(format!(
                "edit format {} does not match this build's {FORMAT_VERSION}",
                self.format_version
            ));
        }
        if self.link_id.trim().is_empty() {
            return Err("edit manifest has no link identity".into());
        }
        Ok(())
    }
}

/// The producer's answer to the **last edit**; written for success as well, so success and refusal
/// are equally visible and can be rechecked.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkStatus {
    pub format: String,
    pub format_version: u32,
    pub link_id: String,
    pub ok: bool,
    /// Protocol-level error code ([`error_code`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    /// Human-readable reason. A failure must **name the field** (see
    /// [`error_code::GEOMETRY_CHANGED`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The generations after the answer; the consumer decides from them whether to re-export.
    pub revisions: Revisions,
    pub updated_unix_ms: u64,
}

impl LinkStatus {
    /// The initial value for "no edit has happened yet"; the producer writes it together with the
    /// manifest.
    pub fn initial(link_id: &str, revisions: Revisions) -> Self {
        Self {
            format: STATUS_FORMAT.into(),
            format_version: FORMAT_VERSION,
            link_id: link_id.to_string(),
            ok: true,
            code: None,
            error: None,
            revisions,
            updated_unix_ms: crate::now_ms(),
        }
    }

    pub fn is_current(&self, link_id: &str) -> bool {
        self.format == STATUS_FORMAT
            && self.format_version == FORMAT_VERSION
            && self.link_id == link_id
    }
}

/// Stable values of `LinkStatus.code`: **protocol promises** (only grow, never change); text is
/// for display only.
pub mod error_code {
    pub const DOCUMENT_CLOSED: u32 = 1;
    pub const FX_PROCESSOR_CLOSED: u32 = 2;
    pub const VIEW_CLOSED_OR_UNKNOWN: u32 = 3;
    pub const VIEW_IDENTITY_MISMATCH: u32 = 4;
    pub const ROUTE_CHANGED_WHILE_QUEUED: u32 = 5;
    pub const ROUTE_OTHER_DOCUMENT: u32 = 6;
    pub const LEASE_REVOKED: u32 = 7;
    pub const INSTANCE_CLOSED: u32 = 8;
    /// The host never bound this instance to an ARA document (terminal). Kept apart from
    /// `DOCUMENT_CLOSED`: "reopen the plugin window" would walk the same path and fail the same
    /// way.
    pub const ARA_NOT_BOUND: u32 = 9;

    // ── Answers to write-back (edits.hfsedit) ─────────────────────────────────

    pub const UNSUPPORTED_FORMAT: u32 = 10;
    pub const MODEL_NOT_READY: u32 = 11;
    pub const CONFLICT: u32 = 12;
    /// The consumer touched host-owned geometry; `error` carries a diff list that **names the
    /// fields**.
    pub const GEOMETRY_CHANGED: u32 = 13;
    pub const INVALID_EDIT: u32 = 14;
    pub const LINK_MISMATCH: u32 = 15;

    // ── Answers about render state ('plugin_get_apply_state') ─────────────────

    /// No renderable clip for a continuous period: the host published an empty model. Not a render
    /// failure but "the render input stays empty"; repairs differ (host model vs budget).
    pub const NO_RENDERABLE_CLIP: u32 = 16;
    pub const RENDER_FAILED: u32 = 17;
}

/// Handoff identity: `<source_kind>:<host_label>:<doc_key>`.
///
/// Lets the consumer attach edits to "one particular handoff" (host-side clip/track ids are not
/// necessarily stable across sessions). `doc_key` is given by the producer (ARA: the
/// `TrackBindings` signature, Capture: the first take, bridge: self-reported).
pub fn link_id(source_kind: SourceKind, host_label: &str, doc_key: &str) -> String {
    format!(
        "{}:{}:{}",
        source_kind.tag(),
        sanitize(host_label),
        sanitize(doc_key)
    )
}

/// Squeezes arbitrary text into a legal `link_id` segment (printable, no separator, length-capped).
fn sanitize(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "unnamed".to_string()
    } else {
        trimmed.chars().take(96).collect()
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests;
