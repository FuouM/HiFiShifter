//! Project file model, version constant and wire-format (de)serialization.

use super::migrate::{apply_load_migrations, LoadMigrationReport};
use super::scale::{default_base_scale, CustomScale};
use crate::state::{SynthPipelineKind, TimelineState};
use crate::time_stretch::UserStretchAlgorithm;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

// --- Media registry ---

/// Project media registry entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaEntry {
    pub id: String,
    /// Original absolute path at import time.
    pub original_path: String,
    /// Path relative to the project file (written on save).
    pub relative_path: String,
    /// SHA-256 of the file content, for integrity checks.
    pub sha256: [u8; 32],
}

// --- Synthesis configuration ---

/// Project-level synthesis configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SynthConfig {
    /// Project default synthesis pipeline; with `None` the Track's `pitch_analysis_algo` decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_pipeline: Option<SynthPipelineKind>,
    /// Project override of the external time stretch algorithm; `None` inherits the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stretch_algorithm_override: Option<UserStretchAlgorithm>,
    /// Project override of the HiFiGAN mel-stretch switch; `None` inherits the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hifigan_mel_stretch_override: Option<bool>,
}

impl SynthConfig {
    fn is_default(&self) -> bool {
        self.default_pipeline.is_none()
            && self.stretch_algorithm_override.is_none()
            && self.hifigan_mel_stretch_override.is_none()
    }
}

// --- Project file ---

/// Latest project file version read and written by this program.
///
/// A file with a higher version must be confirmed by the user before loading is attempted.
/// Version history (v4 to v8) and the reason v7 keeps no compatibility branch:
/// see docs/backend/hifishifter-kernel/project.md.
///
/// v7: param blocks became "Take source-domain edit set + derived view"; v8: three-layer gain
/// normalization and Take-level MIDI content (`ClipTake.midi_take`) became authoritative.
pub const CURRENT_PROJECT_FILE_VERSION: u32 = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProjectFile {
    pub version: u32,
    pub name: String,
    /// User notes; omitted when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes_markdown: String,
    /// Notebook attachments (images / clipboard payloads) with **bytes (base64) embedded here**;
    /// a `BTreeMap` keeps the serialization order stable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notebook_assets: BTreeMap<String, crate::notebook_assets::NotebookAsset>,
    pub timeline: TimelineState,
    /// Base musical parameters (scale / time signature / grid) are always serialized; they must
    /// not rely on "absent = default".
    #[serde(default = "default_base_scale")]
    pub base_scale: String,
    #[serde(default = "default_beats_per_bar")]
    pub beats_per_bar: u32,
    /// Base time signature denominator (new in v2; old projects deserialize to 4).
    #[serde(default = "default_time_signature_denominator")]
    pub time_signature_denominator: u32,
    #[serde(default = "default_grid_size")]
    pub grid_size: String,
    #[serde(default)]
    pub use_custom_scale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_scale: Option<CustomScale>,
    /// Media file registry (new in v2; empty for old projects).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_registry: Vec<MediaEntry>,
    /// Project-level synthesis configuration (new in v2; default for old projects).
    #[serde(default, skip_serializing_if = "SynthConfig::is_default")]
    pub synth_config: SynthConfig,
    /// Whether saving also writes the UNDO operation records (project-level; opening always
    /// tries to read them). Absent in old files means off.
    #[serde(default)]
    pub save_undo_history: bool,
}

impl ProjectFile {
    pub fn new(
        name: String,
        timeline: TimelineState,
        base_scale: String,
        beats_per_bar: u32,
        time_signature_denominator: u32,
        grid_size: String,
    ) -> Self {
        Self {
            version: CURRENT_PROJECT_FILE_VERSION,
            name,
            notes_markdown: String::new(),
            notebook_assets: BTreeMap::new(),
            timeline,
            base_scale,
            beats_per_bar,
            time_signature_denominator,
            grid_size,
            use_custom_scale: false,
            custom_scale: None,
            media_registry: Vec::new(),
            synth_config: SynthConfig::default(),
            save_undo_history: false,
        }
    }
}

fn default_beats_per_bar() -> u32 {
    4
}

fn default_time_signature_denominator() -> u32 {
    4
}

fn default_grid_size() -> String {
    "1/4".to_string()
}

// --- Serialization / deserialization ---

#[derive(Debug, Deserialize)]
struct ProjectFileVersionProbe {
    #[serde(default)]
    version: Option<u32>,
}

/// Read only the version number at the head of the project file (no full timeline parse).
pub fn read_project_file_version(bytes: &[u8]) -> Option<u32> {
    if let Ok(probe) = rmp_serde::from_slice::<ProjectFileVersionProbe>(bytes) {
        if probe.version.is_some() {
            return probe.version;
        }
    }
    serde_json::from_slice::<ProjectFileVersionProbe>(bytes)
        .ok()
        .and_then(|probe| probe.version)
}

/// Load a project file from bytes with automatic format detection: MessagePack first (v3), then
/// JSON as fallback (v1/v2 compatibility).
pub fn load_project_file(bytes: &[u8]) -> Result<ProjectFile, String> {
    load_project_file_with_report(bytes).map(|(pf, _)| pf)
}

/// Like [`load_project_file`] but also returns the load-boundary migration
/// report (see [`LoadMigrationReport`]).
pub fn load_project_file_with_report(
    bytes: &[u8],
) -> Result<(ProjectFile, LoadMigrationReport), String> {
    // Try MessagePack first (new format).
    if let Ok(pf) = rmp_serde::from_slice::<ProjectFile>(bytes) {
        return Ok(apply_load_migrations(pf));
    }
    // Fallback: JSON (old project files).
    serde_json::from_slice(bytes)
        .map_err(|e| format!("无法解析工程文件: {}", e))
        .map(apply_load_migrations)
}

pub fn is_json_project_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
}

pub fn serialize_project_file_for_path(pf: &ProjectFile, path: &Path) -> Result<Vec<u8>, String> {
    if is_json_project_path(path) {
        // A .json suffix saves compact JSON (pretty-printing bloats long parameter curves).
        return serde_json::to_vec(pf).map_err(|e| e.to_string());
    }
    rmp_serde::to_vec_named(pf).map_err(|e| e.to_string())
}
