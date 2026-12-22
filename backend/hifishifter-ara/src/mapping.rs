//! ARA document model to `TimelineState` mapping.
//!
//! Inputs ARA cannot express are degraded explicitly (see [`LOST_FIELDS`]), never filled with
//! silent defaults.
//!
//! Design notes: docs/backend/hifishifter-ara/mapping.md

use hifishifter_kernel::editor::assembly::{RegionRow, TrackRow};
use hifishifter_kernel::state::TimelineState;
use serde::Deserialize;
use std::collections::HashMap;

/// ARA document (the JSON shape captured by probe Task 1).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AraDocument {
    /// Document name.
    #[serde(default, rename = "documentName")]
    pub document_name: String,
    /// **Project (document) sample rate**, reported by the host through the ARA companion API
    /// (VST3 `ProcessSetup`). Not an ARA struct field: the plugin adds it from the VST3 side.
    ///
    /// `None` / `0` / non-finite all mean "unknown"; the mapping then clamps the window.
    #[serde(default, skip)]
    pub project_sample_rate: Option<f64>,
    /// Audio sources.
    #[serde(default, rename = "audioSources")]
    pub audio_sources: Vec<AraAudioSource>,
    /// Musical contexts (with their region sequences).
    #[serde(default, rename = "musicalContexts")]
    pub musical_contexts: Vec<AraMusicalContext>,
    /// Audio modifications.
    #[serde(default, rename = "audioModifications")]
    pub audio_modifications: Vec<AraAudioModification>,
    /// Playback regions.
    #[serde(default, rename = "playbackRegions")]
    pub playback_regions: Vec<AraPlaybackRegion>,
    /// Host handle of each region sequence, **aligned one to one with the flat sequence order**
    /// (0 = destroyed). Shares the flat index with `region_sequence_index`, which is what lets
    /// a region's stale index be translated into its real sequence slot.
    #[serde(default, skip)]
    pub sequence_refs: Vec<u64>,
}

/// One `ARAAudioSource`.
#[derive(Debug, Clone, Deserialize)]
pub struct AraAudioSource {
    /// Stable id (on REAPER, the absolute path of the media).
    #[serde(rename = "persistentID")]
    pub persistent_id: String,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Source sample rate.
    #[serde(default, rename = "sampleRate")]
    pub sample_rate: f64,
    /// Source sample count.
    #[serde(default, rename = "sampleCount")]
    pub sample_count: i64,
    /// Source duration (seconds).
    #[serde(default, rename = "durationSeconds")]
    pub duration_seconds: f64,
    /// Channel count.
    #[serde(default, rename = "channelCount")]
    pub channel_count: i32,
    /// Whether the host granted sample access.
    #[serde(default, rename = "sampleAccessEnabled")]
    pub sample_access_enabled: bool,
    /// Whether the host deactivated the source for undo/offline
    /// (`deactivateAudioSourceForUndoHistory(true)`). Independent of `sample_access_enabled`:
    /// folding both into one boolean would lose the correct read state on reactivation.
    #[serde(default, rename = "deactivated")]
    pub deactivated: bool,
}

/// One `ARAMusicalContext`.
#[derive(Debug, Clone, Deserialize)]
pub struct AraMusicalContext {
    /// Context name.
    #[serde(default)]
    pub name: Option<String>,
    /// Region sequences of the context.
    #[serde(default, rename = "regionSequences")]
    pub region_sequences: Vec<AraRegionSequence>,
}

/// One `ARARegionSequence` (about a track).
///
/// Has no persistentID field; the identity is the host model-ref key (see
/// `MappingIdentities`).
#[derive(Debug, Clone, Deserialize)]
pub struct AraRegionSequence {
    /// Sequence name (on REAPER, the track name).
    #[serde(default)]
    pub name: Option<String>,
    /// Host order index.
    #[serde(default, rename = "orderIndex")]
    pub order_index: i32,
    /// Host sequence colour (`#rrggbb`); passed through to the track colour.
    #[serde(default)]
    pub color: Option<String>,
    /// Number of regions under this sequence; used to split when `region_sequence_index` is
    /// absent.
    #[serde(default, rename = "playbackRegionCount")]
    pub playback_region_count: i64,
}

/// One `ARAAudioModification` (about a take).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AraAudioModification {
    /// Stable id.
    #[serde(rename = "persistentID")]
    pub persistent_id: String,
    /// Stable id of the owning source.
    #[serde(rename = "audioSourcePersistentID")]
    pub audio_source_persistent_id: String,
}

/// One `ARAPlaybackRegion` (about a clip).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AraPlaybackRegion {
    /// Region name.
    #[serde(default)]
    pub name: Option<String>,
    /// Stable id of the owning source.
    #[serde(rename = "audioSourcePersistentID")]
    pub audio_source_persistent_id: String,
    /// Stable id of the owning modification.
    #[serde(rename = "audioModificationPersistentID")]
    pub audio_modification_persistent_id: String,
    /// **Ownership edge of real ARA**: which region sequence the region belongs to. The probe
    /// dump lacks it, so it may be absent.
    #[serde(default, rename = "regionSequenceIndex")]
    pub region_sequence_index: Option<usize>,
    /// Host region sequence handle (raw address of `ARARegionSequenceRef`); stable within a
    /// document, so ownership resolves through it before `region_sequence_index`.
    #[serde(default, rename = "regionSequenceRef")]
    pub sequence_model_ref: Option<u64>,
    /// Start on the modification timeline (seconds).
    #[serde(default, rename = "startInModificationTime")]
    pub start_in_modification_time: f64,
    /// Length on the modification timeline (seconds).
    #[serde(default, rename = "durationInModificationTime")]
    pub duration_in_modification_time: f64,
    /// Start on the playback timeline (seconds).
    #[serde(default, rename = "startInPlaybackTime")]
    pub start_in_playback_time: f64,
    /// Length on the playback timeline (seconds).
    #[serde(default, rename = "durationInPlaybackTime")]
    pub duration_in_playback_time: f64,
    /// Whether the host enabled time stretching.
    #[serde(default, rename = "isTimestretchEnabled")]
    pub is_timestretch_enabled: bool,
    /// Content-based fade at the head.
    #[serde(default, rename = "hasContentBasedFadeAtHead")]
    pub has_content_based_fade_at_head: bool,
    /// Content-based fade at the tail.
    #[serde(default, rename = "hasContentBasedFadeAtTail")]
    pub has_content_based_fade_at_tail: bool,
}

/// Inputs that ARA's playback transformation / region structure **cannot express** but rendering
/// needs. Recovered from the host only when a native extension exists (see the docs page); ARA-only
/// hosts get safe defaults. Register any new "ask the host" input here first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostField {
    /// Reversed playback: ARA's playback transformation has **no** direction bit.
    Reversed,
    /// Fade shape and curvature.
    FadeShapeAndCurvature,
    /// Fade length.
    FadeLength,
    /// Loop source.
    LoopSource,
    /// Tempo map. Not a field ARA cannot express (`Tempo` / `BarSignatures` are ARA 2.0
    /// content); registered because it depends on host content reading.
    TempoMap,
    /// Item / take gain.
    ItemGain,
    /// Content fingerprint of the source file (ARA gives only the path).
    SourceFileFingerprint,
}

/// Render inputs that cannot be obtained from ARA itself; see [`LostField`] for where the host
/// recovers each.
pub const LOST_FIELDS: &[LostField] = &[
    LostField::Reversed,
    LostField::FadeShapeAndCurvature,
    LostField::FadeLength,
    LostField::LoopSource,
    LostField::TempoMap,
    LostField::ItemGain,
    LostField::SourceFileFingerprint,
];

/// Reason a mapping failed.
#[derive(Debug)]
pub enum MappingError {
    /// JSON shape mismatch.
    Json(serde_json::Error),
    /// A region references a nonexistent source.
    UnknownSource(String),
    /// A region references a nonexistent modification.
    UnknownModification(String),
    /// Region ownership out of range.
    UnknownRegionSequence(usize),
    /// Playback duration is 0 or not finite.
    NonPositivePlaybackDuration,
}

impl std::fmt::Display for MappingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(error) => write!(f, "ara document json: {error}"),
            Self::UnknownSource(id) => write!(f, "playback region references unknown source {id}"),
            Self::UnknownModification(id) => {
                write!(f, "playback region references unknown modification {id}")
            }
            Self::UnknownRegionSequence(index) => {
                write!(f, "playback region references region sequence {index}")
            }
            Self::NonPositivePlaybackDuration => {
                write!(f, "playback region has a non-positive playback duration")
            }
        }
    }
}

impl std::error::Error for MappingError {}

impl From<serde_json::Error> for MappingError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// Deserialises one ARA document.
pub fn ara_document_from_json(text: &str) -> Result<AraDocument, MappingError> {
    Ok(serde_json::from_str(text)?)
}

/// Accepted project sample rate range. Matches the media read gate of `render/source.rs` so
/// one side never rejects a rate the other treats as authoritative.
const PLAUSIBLE_SAMPLE_RATE_RANGE: std::ops::RangeInclusive<f64> = 8000.0..=384_000.0;

/// The resolved project sample rate and where it came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectRate {
    /// Project sample rate (Hz).
    pub rate: f64,
    /// Origin, for logs and forensics.
    pub origin: ProjectRateOrigin,
}

/// Origin of the project sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectRateOrigin {
    /// Reported by the host through the ARA companion API (VST3 `ProcessSetup`): the only
    /// authoritative source.
    Host,
    /// No signal available.
    Unknown,
}

/// Resolves the project sample rate: only the host-reported rate is authoritative; deriving it
/// from `sampleCount / durationMod` is unidentifiable. Without a rate the window is clamped.
pub fn resolve_project_rate(doc: &AraDocument) -> ProjectRate {
    if let Some(rate) = doc
        .project_sample_rate
        .filter(|rate| rate.is_finite() && PLAUSIBLE_SAMPLE_RATE_RANGE.contains(rate))
    {
        return ProjectRate {
            rate,
            origin: ProjectRateOrigin::Host,
        };
    }
    ProjectRate {
        rate: 0.0,
        origin: ProjectRateOrigin::Unknown,
    }
}

/// Which sample rate the host's "modification time" seconds are based on (Cubase 15: project;
/// REAPER: source). A wrong domain scales the start by 8.8% and clips vanish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModificationTimeDomain {
    /// Modification time is in **source-domain** seconds (REAPER; literal ARA 2.0 meaning).
    Source,
    /// Modification time is in **project-domain** seconds (Cubase 15).
    Project,
    /// Undecidable: keep the historic behaviour (project-domain conversion) and **always**
    /// leave one reading line in the log.
    Unknown,
}

impl ModificationTimeDomain {
    /// Language-neutral class name for logs and diagnostic bundles.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Project => "project",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the start / window position must be multiplied by `projectRate / sourceRate`.
    /// `Unknown` takes the same path as `Project` so the historic behaviour is unchanged.
    pub const fn scales_positions(self) -> bool {
        matches!(self, Self::Project | Self::Unknown)
    }
}

/// Explicit override from `HFS_ARA_TIME_DOMAIN` (`source` / `project`; other values mean
/// automatic detection). An escape hatch for a wrong domain decision.
fn forced_time_domain() -> Option<ModificationTimeDomain> {
    let raw = std::env::var("HFS_ARA_TIME_DOMAIN").ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "source" => Some(ModificationTimeDomain::Source),
        "project" => Some(ModificationTimeDomain::Project),
        _ => None,
    }
}

/// `HFS_ARA_DROP_OUT_OF_RANGE=1`: restores the historic "whole window out of range => skip the
/// whole region" behaviour (the default now degrades to a silent clip, I9).
fn drop_out_of_range_enabled() -> bool {
    std::env::var("HFS_ARA_DROP_OUT_OF_RANGE")
        .ok()
        .is_some_and(|raw| matches!(raw.trim(), "1" | "true" | "TRUE" | "True"))
}

/// Document-level domain evidence `(source holds, project holds)` from two verifiable
/// fingerprints (never the host name): whole-source coverage, and window-inside-source.
fn domain_evidence(doc: &AraDocument) -> (bool, bool) {
    let project_rate = resolve_project_rate(doc).rate;
    let mut source_evidence = false;
    let mut project_evidence = false;
    for region in &doc.playback_regions {
        let Some(source) = doc
            .audio_sources
            .iter()
            .find(|source| source.persistent_id == region.audio_source_persistent_id)
        else {
            continue;
        };
        let duration = region.duration_in_modification_time;
        let start = region.start_in_modification_time;
        if !(duration.is_finite() && duration > 0.0) || !start.is_finite() {
            continue;
        }
        let source_rate = source.sample_rate;
        let rates_known = source_rate.is_finite()
            && source_rate > 0.0
            && project_rate.is_finite()
            && project_rate > 0.0;
        // Fingerprint 1: one region covers the whole source.
        let frames = source.sample_count as f64;
        if rates_known && frames > 0.0 {
            let tolerance = (frames * 1e-3).max(1.0);
            let hit_source = (duration * source_rate - frames).abs() <= tolerance;
            let hit_project = (duration * project_rate - frames).abs() <= tolerance;
            if hit_source && !hit_project {
                source_evidence = true;
            }
            if hit_project && !hit_source {
                project_evidence = true;
            }
        }
        // Fingerprint 2: the source window solved by each hypothesis must lie inside the source.
        let span = source.duration_seconds;
        if rates_known && span.is_finite() && span > 0.0 {
            let epsilon = 1.0 / source_rate.max(1.0);
            let fits_source = start >= -epsilon && start + duration <= span + epsilon;
            let ratio = project_rate / source_rate;
            let fits_project =
                start * ratio >= -epsilon && (start + duration) * ratio <= span + epsilon;
            if fits_source && !fits_project {
                source_evidence = true;
            }
            if fits_project && !fits_source {
                project_evidence = true;
            }
        }
    }
    (source_evidence, project_evidence)
}

/// Document-wide "modification time" domain verdict from [`domain_evidence`]: only source holds =>
/// `Source`, only project holds => `Project`, otherwise `Unknown` (historic behaviour plus one
/// rate-limited log line with the four numbers).
pub fn resolve_modification_domain(doc: &AraDocument) -> ModificationTimeDomain {
    if let Some(forced) = forced_time_domain() {
        return forced;
    }
    // No regions means no modification time: do not decide, and do not log "undecidable".
    if doc.playback_regions.is_empty() {
        return ModificationTimeDomain::Unknown;
    }
    let (source_evidence, project_evidence) = domain_evidence(doc);
    let resolved = match (source_evidence, project_evidence) {
        (true, false) => ModificationTimeDomain::Source,
        (false, true) => ModificationTimeDomain::Project,
        _ => ModificationTimeDomain::Unknown,
    };
    if resolved == ModificationTimeDomain::Unknown {
        // Log the four numbers: they show which side went out of range (or whether both hold).
        let (region, source) = doc
            .playback_regions
            .iter()
            .find_map(|region| {
                let source = doc
                    .audio_sources
                    .iter()
                    .find(|source| source.persistent_id == region.audio_source_persistent_id)?;
                Some((region, source))
            })
            .map_or((None, None), |(region, source)| {
                (Some(region), Some(source))
            });
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.mapping.domain-unknown",
            format_args!(
                "[ara] the modification-time domain is undecidable for this document \
                 (neither the whole-source fingerprint nor the source-window bound singles out \
                 one): startMod={:.6} durMod={:.6} sourceRate={} projectRate={} sampleCount={}; \
                 keeping the historical project-domain scaling",
                region.map_or(0.0, |region| region.start_in_modification_time),
                region.map_or(0.0, |region| region.duration_in_modification_time),
                source.map_or(0.0, |source| source.sample_rate),
                resolve_project_rate(doc).rate,
                source.map_or(0, |source| source.sample_count),
            ),
        );
    }
    resolved
}

/// The pilot mapping does not read the ARA tempo map yet; the plugin layer overlays the valid
/// VST3 host tempo on top, starting from the default here.
pub const fn default_bpm() -> f64 {
    120.0
}

/// Source sample rates present in the document.
pub fn source_sample_rates(doc: &AraDocument) -> Vec<u32> {
    doc.audio_sources
        .iter()
        .map(|source| source.sample_rate as u32)
        .collect()
}

/// Playback rate of one region (source seconds / project seconds): the host duration ratio times
/// `project_rate / source_rate` (not in the source domain). Without a project rate it does not
/// guess and returns the host ratio.
fn region_playback_rate(
    region: &AraPlaybackRegion,
    source_rate: f64,
    project_rate: f64,
    domain: ModificationTimeDomain,
) -> f64 {
    if !(region.duration_in_playback_time.is_finite() && region.duration_in_playback_time > 0.0) {
        return 1.0;
    }
    let host_ratio = region.duration_in_modification_time / region.duration_in_playback_time;
    if !host_ratio.is_finite() {
        return 1.0;
    }
    if !(project_rate.is_finite() && project_rate > 0.0)
        || !(source_rate.is_finite() && source_rate > 0.0)
    {
        return host_ratio;
    }
    // Source domain: durations are real seconds, a different sample rate is not a stretch, so
    // the host ratio is returned unchanged.
    let rate = if domain.scales_positions() {
        host_ratio * (project_rate / source_rate)
    } else {
        host_ratio
    };
    if rate.is_finite() {
        rate
    } else {
        host_ratio
    }
}

/// Whether any sample has a real playback rate different from 1, i.e. whether ARA really
/// expresses a stretch. Uses the same rate formula as the mapping because comparing the two
/// durations misses stretch when the host converts at the project rate (see
/// [`resolve_project_rate`]).
pub fn has_observed_time_stretch(doc: &AraDocument) -> bool {
    let project_rate = resolve_project_rate(doc).rate;
    let domain = resolve_modification_domain(doc);
    doc.playback_regions.iter().any(|region| {
        let source = doc
            .audio_sources
            .iter()
            .find(|source| source.persistent_id == region.audio_source_persistent_id);
        let source_rate = source.map_or(0.0, |source| source.sample_rate);
        (region_playback_rate(region, source_rate, project_rate, domain) - 1.0).abs() > 1e-9
    })
}

/// Region sequence index owning each region (**uncompressed flat slot**).
fn region_sequence_of(doc: &AraDocument) -> Result<Vec<usize>, MappingError> {
    // Preferred: resolve by host handle. `sequence_model_ref` survives the host rebuilding a
    // sequence; the flat positional index does not.
    if !doc.sequence_refs.is_empty() {
        let mut ref_to_slot: std::collections::HashMap<u64, usize> =
            std::collections::HashMap::new();
        for (slot, reference) in doc.sequence_refs.iter().enumerate() {
            if *reference != 0 {
                ref_to_slot.entry(*reference).or_insert(slot);
            }
        }
        let mut unresolved = 0usize;
        let resolved = doc
            .playback_regions
            .iter()
            .map(|region| {
                let by_ref = region
                    .sequence_model_ref
                    .and_then(|reference| ref_to_slot.get(&reference).copied());
                if by_ref.is_none() && region.sequence_model_ref.is_some() {
                    unresolved += 1;
                }
                by_ref
                    // Handle not found (old host / probe dump): use the region's own position.
                    .or(region.region_sequence_index)
                    // Neither available: put it on the first sequence (the existing fallback).
                    .unwrap_or(0)
            })
            .collect();
        if unresolved > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.region-sequence-ref",
                format_args!(
                    "[ara] {unresolved} playback region(s) reference an unknown region \
                     sequence; falling back to their recorded slot"
                ),
            );
        }
        return Ok(resolved);
    }
    if doc
        .playback_regions
        .iter()
        .all(|region| region.region_sequence_index.is_some())
    {
        return Ok(doc
            .playback_regions
            .iter()
            .map(|region| region.region_sequence_index.unwrap_or(0))
            .collect());
    }

    let mut declared_counts = Vec::new();
    for context in &doc.musical_contexts {
        for sequence in &context.region_sequences {
            declared_counts.push(sequence.playback_region_count.max(0) as usize);
        }
    }
    let declared_total: i64 = declared_counts.iter().map(|count| *count as i64).sum();
    // A declared-count mismatch means missing ownership information, not a corrupt document:
    // fall back to sequential ownership (split by declared count; surplus regions go to the
    // first sequence, which the call site's `unwrap_or(0)` implements) and log one
    // rate-limited warning.
    if !doc.playback_regions.is_empty() && declared_total != doc.playback_regions.len() as i64 {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.region-sequence-count",
            format_args!(
                "[ara] region sequences declare {declared_total} region(s) but the flat list has {}; \
                 attributing the surplus to the first sequence",
                doc.playback_regions.len()
            ),
        );
    }

    let mut owned = Vec::with_capacity(doc.playback_regions.len());
    for (index, count) in declared_counts.iter().enumerate() {
        for _ in 0..*count {
            owned.push(index);
        }
    }
    Ok(owned)
}

/// A skipped region and the reason. A bad region yields no clip and the rest proceed; it never
/// fails the whole mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippedRegion {
    /// Index into `doc.playback_regions`.
    pub index: usize,
    /// Skip reason (language-neutral class name; the text is localised by upper layers).
    pub reason: SkipReason,
}

/// Why a region was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The region points at a nonexistent region sequence.
    UnknownRegionSequence,
    /// The region references a nonexistent audio source.
    UnknownSource,
    /// The region references a nonexistent modification.
    UnknownModification,
    /// Playback duration is 0 or not finite (zero-length item).
    NonPositivePlaybackDuration,
    /// Playback position is not finite (`NaN` / `±inf`): broken host geometry, kept separate
    /// from "non-positive duration" so one bad region does not fail the whole render.
    InvalidPlaybackPosition,
    /// The source window of the region lies entirely outside the source; nothing is readable.
    /// Only produced under `HFS_ARA_DROP_OUT_OF_RANGE=1`; by default such a region degrades to a
    /// silent clip (I9).
    SourceWindowOutsideSource,
    /// The region belongs to a **MIDI item**: no audio; the plugin inventory side takes over
    /// the MIDI content. Information, not a fault.
    MidiItemWithoutAudio,
}

impl SkipReason {
    /// Language-neutral class name, reused by logs and per-clip status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownRegionSequence => "unknown_region_sequence",
            Self::UnknownSource => "unknown_source",
            Self::UnknownModification => "unknown_modification",
            Self::NonPositivePlaybackDuration => "non_positive_duration",
            Self::InvalidPlaybackPosition => "invalid_playback_position",
            Self::SourceWindowOutsideSource => "source_window_outside_source",
            Self::MidiItemWithoutAudio => "midi_item_without_audio",
        }
    }

    /// Whether this skip means "no audio, but not a fault" (not counted as a clip waiting for
    /// audio).
    pub const fn is_expected_silence(self) -> bool {
        matches!(self, Self::MidiItemWithoutAudio)
    }
}

/// Result of the per-region mapping.
pub struct MappingOutcome {
    /// The mapped timeline (successfully mapped regions only).
    pub timeline: TimelineState,
    /// **One to one** with `timeline.clips`: which `doc.playback_regions` index each clip came
    /// from. Callers rely on it to attach clip identity back to region keys; zipping surviving
    /// regions in document order misaligns once any region is skipped.
    pub clip_regions: Vec<usize>,
    /// Skipped regions.
    pub skipped: Vec<SkippedRegion>,
}

/// **Assembly input**: a track table plus a region table (one row per region, **not one clip**;
/// [`hifishifter_kernel::editor::assembly`] decides which clips exist).
pub struct MappingRows {
    /// Track table (region sequence to model track).
    pub tracks: Vec<TrackRow>,
    /// Region table (one row per successful playback region).
    pub rows: Vec<RegionRow>,
    /// **One to one** with `rows`: which `doc.playback_regions` index each row came from.
    pub clip_regions: Vec<usize>,
    /// Skipped regions.
    pub skipped: Vec<SkippedRegion>,
}

/// **Stable identities** supplied by the caller, aligned by index into `doc.playback_regions`
/// (position-derived ids shift after host deletes; `region_key` is stable within a document).
#[derive(Debug, Clone, Default)]
pub struct MappingIdentities {
    /// ARA region key of each region (0 = unknown, fall back to positional identity).
    pub region_keys: Vec<u64>,
    /// Host **model-ref key** of each region sequence (empty string = unknown, fall back to
    /// positional identity).
    ///
    /// **Full length** (destroyed slots included): shares the flat index with
    /// `AraDocument::sequence_refs` and `region_sequence_index`. Destroyed slots hold an empty
    /// string; [`Self::live_sequences`] says that the track must not appear.
    pub sequence_ids: Vec<String>,
    /// Liveness flag at the same index as `sequence_ids` (`false` = the host destroyed that
    /// sequence). Separate because an empty id may mean "destroyed" or "live without a key".
    pub live_sequences: Vec<bool>,
}

/// ARA document to `TimelineState` (the whole document succeeds or fails).
///
/// For callers that only need the timeline; bad regions are dropped silently. Use
/// [`ara_document_to_timeline_reporting`] for per-region detail.
pub fn ara_document_to_timeline(doc: &AraDocument) -> Result<TimelineState, MappingError> {
    Ok(ara_document_to_timeline_reporting(doc)?.timeline)
}

/// ARA document to `TimelineState` with **stable identities** (the preferred entry; the production
/// path `ModelHandle::remap_and_log` must use it). Without identities it derives from position.
pub fn ara_document_to_timeline_with_identities(
    doc: &AraDocument,
    identities: &MappingIdentities,
) -> Result<MappingOutcome, MappingError> {
    ara_document_to_timeline_reporting_with_identities(doc, Some(identities))
}

/// ARA document to `TimelineState`, reporting the per-region skip detail. Stretch lands in
/// `playback_rate` through the duration ratio, not the `isTimestretchEnabled` flag; only `Json`
/// is fatal, a bad region becomes a skip.
pub fn ara_document_to_timeline_reporting(
    doc: &AraDocument,
) -> Result<MappingOutcome, MappingError> {
    ara_document_to_timeline_reporting_with_identities(doc, None)
}

/// Implementation of [`ara_document_to_timeline_reporting`]; with `identities == None` it uses
/// positional identities. A thin shell: building clips moved into
/// [`hifishifter_kernel::editor::assembly`], and this path is equivalent to
/// `assemble(&[], &rows)`.
fn ara_document_to_timeline_reporting_with_identities(
    doc: &AraDocument,
    identities: Option<&MappingIdentities>,
) -> Result<MappingOutcome, MappingError> {
    let mapped = ara_document_to_rows(doc, identities)?;
    let assembly = hifishifter_kernel::editor::assembly::assemble(&[], &mapped.rows);
    Ok(MappingOutcome {
        timeline: assembly.timeline(&mapped.tracks, default_bpm()),
        clip_regions: mapped.clip_regions,
        skipped: mapped.skipped,
    })
}

/// ARA document to **assembly input**: one row per playback region, **not one clip**.
///
/// The conversion conventions stay here: project/source rate conversion, SECTION and mirror
/// window resolution, the "outside the source" skip and its rate-limited reading. They are
/// facts of the mapping, unrelated to assembly.
pub fn ara_document_to_rows(
    doc: &AraDocument,
    identities: Option<&MappingIdentities>,
) -> Result<MappingRows, MappingError> {
    let project = resolve_project_rate(doc);
    // Domain decided once: start / end / rate must land in the same domain (I10).
    let domain = resolve_modification_domain(doc);
    let sources: HashMap<&str, &AraAudioSource> = doc
        .audio_sources
        .iter()
        .map(|source| (source.persistent_id.as_str(), source))
        .collect();
    let modifications: HashMap<&str, &str> = doc
        .audio_modifications
        .iter()
        .map(|modification| {
            (
                modification.persistent_id.as_str(),
                modification.audio_source_persistent_id.as_str(),
            )
        })
        .collect();

    let mut tracks: Vec<TrackRow> = Vec::new();
    // `Option`: a destroyed sequence slot must not appear on the timeline. `None` produces no
    // track but keeps the index alignment (ownership uses the uncompressed flat slot).
    let mut track_ids: Vec<Option<String>> = Vec::new();
    let live_sequences = identities.map(|ids| ids.live_sequences.as_slice());
    // Regions per flat sequence slot: a sequence with zero regions must not become a track row
    // (empty host tracks come from the host inventory). Counts regions, not clips.
    let ownership = region_sequence_of(doc)?;
    let mut regions_per_sequence = vec![
        0_usize;
        doc.musical_contexts
            .iter()
            .map(|context| context.region_sequences.len())
            .sum()
    ];
    for slot in &ownership {
        if let Some(count) = regions_per_sequence.get_mut(*slot) {
            *count += 1;
        }
    }
    for (position, sequence) in doc
        .musical_contexts
        .iter()
        .flat_map(|context| context.region_sequences.iter())
        .enumerate()
    {
        let live = live_sequences
            .and_then(|live| live.get(position))
            .copied()
            .unwrap_or(true);
        if !live {
            track_ids.push(None);
            continue;
        }
        // Identity is the host model-ref key (ARA has no persistentID for sequences; see
        // `MappingIdentities`); position is the fallback.
        let id = identities
            .and_then(|ids| ids.sequence_ids.get(position))
            .filter(|id| !id.is_empty())
            .map(|id| format!("ara-sequence-{id}"))
            .unwrap_or_else(|| format!("ara-track-{position}"));
        // `order` is the host `orderIndex`; `track_ids` stay in flat position order. Zero-region
        // sequences produce no row; their slot stays `None`.
        if regions_per_sequence.get(position).copied().unwrap_or(0) == 0 {
            track_ids.push(None);
            continue;
        }
        tracks.push(TrackRow {
            id: id.clone(),
            name: sequence.name.clone().unwrap_or_default(),
            order: sequence.order_index,
            // Track colour is the host sequence colour (empty string => kernel default).
            color: sequence.color.clone().unwrap_or_default(),
        });
        track_ids.push(Some(id));
    }
    // First live track: where regions that point at a destroyed sequence land.
    let fallback_track = track_ids.iter().flatten().next().cloned();

    let mut rows: Vec<RegionRow> = Vec::new();
    let mut clip_regions: Vec<usize> = Vec::new();
    let mut skipped: Vec<SkippedRegion> = Vec::new();
    for (index, region) in doc.playback_regions.iter().enumerate() {
        let sequence_index = ownership.get(index).copied().unwrap_or(0);
        // Out of range means an inconsistent document: skip. A destroyed slot (`Some(None)`) is
        // the normal case when the host rebuilds sequences: fall back to the first live track.
        let track_id = match track_ids.get(sequence_index) {
            Some(slot) => slot.clone().or_else(|| fallback_track.clone()),
            None => None,
        };
        let Some(track_id) = track_id else {
            skipped.push(SkippedRegion {
                index,
                reason: SkipReason::UnknownRegionSequence,
            });
            continue;
        };

        let Some(source) = sources
            .get(region.audio_source_persistent_id.as_str())
            .copied()
        else {
            skipped.push(SkippedRegion {
                index,
                reason: SkipReason::UnknownSource,
            });
            continue;
        };
        if !modifications.contains_key(region.audio_modification_persistent_id.as_str()) {
            skipped.push(SkippedRegion {
                index,
                reason: SkipReason::UnknownModification,
            });
            continue;
        }
        if !(region.duration_in_playback_time.is_finite() && region.duration_in_playback_time > 0.0)
        {
            skipped.push(SkippedRegion {
                index,
                reason: SkipReason::NonPositivePlaybackDuration,
            });
            continue;
        }
        if !region.start_in_playback_time.is_finite() {
            skipped.push(SkippedRegion {
                index,
                reason: SkipReason::InvalidPlaybackPosition,
            });
            continue;
        }

        // Rate: host duration ratio times the "project rate / source rate" correction (see
        // `region_playback_rate`): 48 kHz source in a 44.1 kHz project, no stretch => 0.91875.
        let playback_rate = region_playback_rate(region, source.sample_rate, project.rate, domain);
        // Identity prefers the region key: position-derived ids shift after the host deletes an
        // earlier region, and every parameter table is indexed by clip id.
        let key = identities
            .and_then(|ids| ids.region_keys.get(index).copied())
            .filter(|key| *key != 0);
        let clip_id = key
            .map(|key| format!("ara-region-{key}"))
            .unwrap_or_else(|| format!("ara-clip-{}", index + 1));
        let clip_name = region
            .name
            .clone()
            .or_else(|| source.name.clone())
            .unwrap_or_else(|| clip_id.clone());

        // Source window: start and end must be in the same domain. The end goes through
        // `durationPlay × playback_rate` (already includes the rate ratio); the start converts
        // separately. Without a rate the window clamps (pitch-preserving), only when
        // `duration_seconds` is known (0 means "unknown").
        let rate_known = project.rate.is_finite()
            && project.rate > 0.0
            && source.sample_rate.is_finite()
            && source.sample_rate > 0.0;
        let rate_ratio = if rate_known {
            project.rate / source.sample_rate
        } else {
            1.0
        };
        // Start by domain: source domain => unchanged; project domain / undecidable => multiply
        // by `projectRate / sourceRate`. Only the start needs this; the end is domain-safe.
        let start_scale = if rate_known && domain.scales_positions() {
            rate_ratio
        } else {
            1.0
        };
        let raw_start = region.start_in_modification_time * start_scale;
        let raw_end = raw_start
            + if rate_known {
                region.duration_in_playback_time * playback_rate
            } else {
                region.duration_in_modification_time
            };
        let known_duration = source.duration_seconds > 0.0;
        let source_span_end = if known_duration {
            raw_end.min(source.duration_seconds)
        } else {
            raw_end
        };
        let source_span_start = if known_duration {
            raw_start.min(source_span_end)
        } else {
            raw_start
        };
        if known_duration && source_span_end <= source_span_start {
            // I9: an out-of-range window degrades one stretch of audio, never makes a clip vanish:
            // emit a degenerate row (empty window) and log the four quantities.
            let outside = raw_start.clamp(0.0, source.duration_seconds);
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.mapping.window-outside-source",
                format_args!(
                    "[ara] playback_region #{index}: source window [{raw_start:.6}, {raw_end:.6}] \
                     (startMod={:.6} durPlay={:.6} durMod={:.6} ratio={rate_ratio:.6} domain={}) lies \
                     outside the source ({:.6}s at {} Hz); the clip is kept and plays silence",
                    region.start_in_modification_time,
                    region.duration_in_playback_time,
                    region.duration_in_modification_time,
                    domain.as_str(),
                    source.duration_seconds,
                    source.sample_rate,
                ),
            );
            if drop_out_of_range_enabled() {
                // Escape hatch (`HFS_ARA_DROP_OUT_OF_RANGE`): restore the historic skip.
                skipped.push(SkippedRegion {
                    index,
                    reason: SkipReason::SourceWindowOutsideSource,
                });
                continue;
            }
            let key = identities
                .and_then(|ids| ids.region_keys.get(index).copied())
                .filter(|key| *key != 0);
            let clip_id = key
                .map(|key| format!("ara-region-{key}"))
                .unwrap_or_else(|| format!("ara-clip-{}", index + 1));
            let clip_name = region
                .name
                .clone()
                .or_else(|| source.name.clone())
                .unwrap_or_else(|| clip_id.clone());
            rows.push(RegionRow {
                key: key.unwrap_or(0),
                clip_id,
                track_id,
                start_sec: region.start_in_playback_time,
                duration_sec: region.duration_in_playback_time.max(0.0),
                source_start_sec: outside,
                source_end_sec: outside,
                playback_rate,
                name: clip_name,
                source_id: source.persistent_id.clone(),
                modification_id: region.audio_modification_persistent_id.clone(),
                source_sample_rate: source.sample_rate,
                source_duration_sec: source.duration_seconds,
                source_channels: source.channel_count,
                degenerate: true,
            });
            clip_regions.push(index);
            continue;
        }
        // Tolerance of one source sample period: the end is computed from
        // `raw_start + durPlay × playback_rate` and differs from `sampleCount / sampleRate` by a
        // floating-point tail; a sub-sample overshoot reads as silence by ARA definition.
        let span_epsilon = 1.0 / source.sample_rate.max(1.0);
        if raw_end > source_span_end + span_epsilon {
            // Should no longer appear after the start conversion. Kept as a regression sentinel
            // for a host that changes its convention; rate-limited.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.mapping.window-clamped",
                format_args!(
                    "[ara] playback_region #{index}: consumed source window [{raw_start:.6}, {raw_end:.6}] \
                     exceeds the source ({:.6}s at {} Hz); clamping to the source so the tail renders as \
                     silence instead of failing the whole timeline",
                    source.duration_seconds,
                    source.sample_rate,
                ),
            );
        }

        rows.push(RegionRow {
            key: key.unwrap_or(0),
            clip_id,
            track_id,
            start_sec: region.start_in_playback_time,
            // The clip length is not clamped to the renderable source span: it is a host fact and
            // must equal the host item. The render layer zero-fills the gap (render/input.rs).
            duration_sec: region.duration_in_playback_time.max(0.0),
            source_start_sec: source_span_start,
            source_end_sec: source_span_end,
            playback_rate,
            name: clip_name,
            source_id: source.persistent_id.clone(),
            modification_id: region.audio_modification_persistent_id.clone(),
            source_sample_rate: source.sample_rate,
            source_duration_sec: source.duration_seconds,
            source_channels: source.channel_count,
            degenerate: false,
        });
        // The index is the original document index (`ara-clip-{index+1}` matches it), so
        // identities stay stable when a region in between is skipped.
        clip_regions.push(index);
    }

    Ok(MappingRows {
        tracks,
        rows,
        clip_regions,
        skipped,
    })
}

/// One verifiable summary line. The format is pinned so capture logs stay diffable (criterion
/// A1 compares this line); do not reorder or respell fields.
pub fn summary_line(document: &AraDocument, timeline: &TimelineState) -> String {
    let region_sequences: usize = document
        .musical_contexts
        .iter()
        .map(|context| context.region_sequences.len())
        .sum();
    format!(
        "ara: sources={} modifications={} regionSequences={} playbackRegions={} clips={}",
        document.audio_sources.len(),
        document.audio_modifications.len(),
        region_sequences,
        document.playback_regions.len(),
        timeline.clips.len(),
    )
}

/// Records the playback start of each clip so ARA updates can be checked after the host moves
/// an item. Only the first 8 starts are printed; the total stays in the line.
pub fn clip_starts_line(timeline: &TimelineState) -> String {
    const HEAD: usize = 8;
    let total = timeline.clips.len();
    let starts = timeline
        .clips
        .iter()
        .take(HEAD)
        .map(|clip| format!("{:.6}", clip.start_sec))
        .collect::<Vec<_>>();
    format!("ara: clipStartsSec=[{}] n={total}", starts.join(","))
}

#[cfg(test)]
mod tests;
