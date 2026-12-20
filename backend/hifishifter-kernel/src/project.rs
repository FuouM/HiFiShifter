//! Project file model, serialization and load migrations.
//!
//! Design notes: docs/backend/hifishifter-kernel/project.md

use crate::state::{SynthPipelineKind, TimelineState};
use crate::time_stretch::UserStretchAlgorithm;
use crate::unicode_path::{
    normalize_relative_path, normalize_relative_path_nfd, normalize_text_nfc, normalize_text_nfd,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Component;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CustomScale {
    pub id: String,
    pub name: String,
    pub notes: Vec<u8>,
}

impl CustomScale {
    pub fn normalized(&self) -> Self {
        let mut unique = std::collections::BTreeSet::new();
        for n in &self.notes {
            unique.insert(n % 12);
        }
        let mut notes: Vec<u8> = unique.into_iter().collect();
        if notes.is_empty() {
            notes = vec![0, 2, 4, 5, 7, 9, 11];
        }
        Self {
            id: if self.id.trim().is_empty() {
                "custom".to_string()
            } else {
                self.id.trim().to_string()
            },
            name: if self.name.trim().is_empty() {
                "Custom Scale".to_string()
            } else {
                self.name.trim().to_string()
            },
            notes,
        }
    }
}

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

pub fn default_base_scale() -> String {
    "C".to_string()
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

/// Load migration shared by all on-disk forms (JSON and MessagePack follow the same rules).
fn apply_load_migrations(mut pf: ProjectFile) -> ProjectFile {
    // Ordering red line: normalize_clip_takes() must run before any sync_clip_takes_from_flat()
    // (the Clip media fields are only a projection of the active take; syncing first would erase
    // them). The direction is always Take to Clip.
    pf.timeline.normalize_clip_takes();
    // v8 one-shot migration: the old single gain moves from the take to the item layer, after
    // normalize (pre-v4 flat projects have no takes until normalize materializes one).
    if pf.version < 8 {
        for clip in &mut pf.timeline.clips {
            clip.migrate_legacy_gain_split();
        }
    }
    pf.timeline.migrate_legacy_common_param_curves();
    // The old dense format (pitch_edit a full copy of pitch_orig) is zeroed once here, not on
    // the read path (that would clear legitimate VocalShifter-imported target lines).
    let cleared_dense = pf.timeline.migrate_legacy_dense_pitch_edit();
    if cleared_dense > 0 {
        log::info!(
            "[migrate] cleared {cleared_dense} legacy dense pitch_edit curve(s) to the 0 sentinel"
        );
    }
    pf.timeline.migrate_legacy_breath_separation(pf.version);
    pf.timeline.restore_derived_clip_fields();
    /*
     * 一次性修复**已经落盘**的、没有合法解释的源窗口与循环周期。
     *
     * 覆盖三种状态（判据全在 `Clip::normalize_source_window`）：
     * - 跨度塌成零（所有回绕 / 平铺数学的周期归零）；
     * - Loop 窗口**内翻**（`source_end < source_start`，回绕方向整体反向）；
     * - `loop_period_sec` 退化到比一帧还小。
     *
     * 【为什么必须在 sync_clip_takes_from_flat 之前】那一步把 Clip 的投影写回
     * Take；先修 Clip 才能让修好的值一起投影过去。顺序反了会白修一次。
     *
     * 【为什么要在加载时做】这三种状态都是"拖一下就整窗卡死"的周期来源，而且已经
     * 被写进了用户工程。只在前端 Slip 与写入路径上加闸，修不了历史数据。
     */
    let repaired_windows = pf.timeline.normalize_clip_source_windows();
    if repaired_windows > 0 {
        log::warn!(
            "[migrate] repaired {repaired_windows} degenerate clip source window(s) \
             (collapsed span, inside-out loop window, or sub-frame loop period)"
        );
    }
    pf.timeline.sync_clip_takes_from_flat();
    pf
}

/// Load a project file from bytes with automatic format detection: MessagePack first (v3), then
/// JSON as fallback (v1/v2 compatibility).
pub fn load_project_file(bytes: &[u8]) -> Result<ProjectFile, String> {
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

// --- Path handling ---

pub fn project_name_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string()
}

fn compute_relative_source_path(source_path: &Path, project_path: &Path) -> Option<String> {
    let project_dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    let base_dir_abs = if project_dir.is_absolute() {
        project_dir.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(project_dir)
    };
    let source_abs = if source_path.is_absolute() {
        source_path.to_path_buf()
    } else {
        base_dir_abs.join(source_path)
    };

    let base_components: Vec<Component<'_>> = base_dir_abs.components().collect();
    let source_components: Vec<Component<'_>> = source_abs.components().collect();

    let mut common = 0usize;
    while common < base_components.len()
        && common < source_components.len()
        && base_components[common] == source_components[common]
    {
        common += 1;
    }

    if common == 0 {
        return None;
    }

    let mut rel_parts: Vec<String> = Vec::new();

    for comp in &base_components[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel_parts.push("..".to_string());
        }
    }

    for comp in &source_components[common..] {
        match comp {
            Component::Normal(part) => rel_parts.push(part.to_string_lossy().to_string()),
            Component::ParentDir => rel_parts.push("..".to_string()),
            Component::CurDir => {}
            _ => {}
        }
    }

    if rel_parts.is_empty() {
        return None;
    }

    Some(normalize_relative_path(&rel_parts.join("/")))
}

pub fn prepare_source_paths_for_save(mut tl: TimelineState, project_path: &Path) -> TimelineState {
    tl.sync_clip_takes_from_flat();
    for c in tl.clips.iter_mut() {
        for take in &mut c.takes {
            if let Some(sp) = take.source_path.clone() {
                let trimmed = sp.trim();
                if trimmed.is_empty() {
                    take.source_path_relative = None;
                } else {
                    let p = PathBuf::from(trimmed);
                    if p.is_absolute() {
                        take.source_path_relative = compute_relative_source_path(&p, project_path);
                    } else {
                        take.source_path_relative = Some(normalize_relative_path(trimmed));
                    }
                }
            } else {
                take.source_path_relative = None;
            }
        }
        // Keep the in-memory projection of the active take consistent with the on-disk data.
        let active_take = c
            .active_take_id
            .as_deref()
            .and_then(|id| c.takes.iter().find(|t| t.id == id))
            .or_else(|| c.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(c);
        }
    }
    tl
}

fn curve_is_all_zero(curve: &[f32]) -> bool {
    curve.iter().all(|value| *value == 0.0)
}

/// Slimming before saving: base/semantic parameters are serialized as is; pure cache/derived
/// data (`waveform_preview`, the redundant `pitch_edit` / `pitch_orig` copy, `tension_orig`,
/// all-zero curves, `project_scale_notes`) is emptied but the fields stay (old versions need
/// them) and are regenerated later.
pub fn prepare_timeline_for_project_save(
    mut tl: TimelineState,
    project_path: &Path,
) -> TimelineState {
    tl.sync_clip_takes_from_flat();
    for clip in &mut tl.clips {
        for take in &mut clip.takes {
            // Write the authoritative MIDI content as a mirror older versions can read (a plain
            // MIDI Take mirrors as empty, not as a wrong pitch override).
            take.normalize_midi_take();
            take.waveform_preview = None;
            // Ensure the saved project carries the content fingerprint: old projects without one
            // get it computed once from disk (None when the file is missing).
            if take.source_file_fingerprint.is_none() {
                if let Some(source_path) = take.source_path.as_deref().map(str::trim) {
                    if !source_path.is_empty() {
                        take.source_file_fingerprint =
                            crate::audio_utils::compute_file_fingerprint(Path::new(source_path));
                    }
                }
            }
        }
        let active_take = clip
            .active_take_id
            .as_deref()
            .and_then(|id| clip.takes.iter().find(|t| t.id == id))
            .or_else(|| clip.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(clip);
        }
        // Base media information (duration_*, source_sample_rate) is always serialized.
        if let Some(curves) = clip.extra_curves.as_mut() {
            curves.retain(|_, curve| !curve.is_empty());
            if curves.is_empty() {
                clip.extra_curves = None;
            }
        }
        if let Some(params) = clip.extra_params.as_mut() {
            if params.is_empty() {
                clip.extra_params = None;
            }
        }
    }

    for params in tl.params_by_root_track.values_mut() {
        // The derived view is not authoritative: clear it before saving.
        params.param_block_view = None;
        if params.pitch_edit_user_modified {
            // orig is the baseline of unedited frames and is kept; an all-zero orig is omitted.
            if curve_is_all_zero(&params.pitch_orig) {
                params.pitch_orig.clear();
            }
            if curve_is_all_zero(&params.pitch_edit) {
                params.pitch_edit.clear();
            }
        } else {
            // Unedited, pitch_edit is just a synced copy of pitch_orig; persisting one is enough.
            params.pitch_edit.clear();
            if curve_is_all_zero(&params.pitch_orig) {
                params.pitch_orig.clear();
            }
        }

        // tension_orig is never read by rendering; always omitted on save.
        params.tension_orig.clear();
        if curve_is_all_zero(&params.tension_edit) {
            params.tension_edit.clear();
        }

        // An empty curve and a missing key mean the same (the parameter default).
        params.extra_curves.retain(|_, curve| !curve.is_empty());
    }
    // A root-track parameter record with no user data after slimming is deleted; opening a
    // project recreates it on demand with ensure_params_for_root.
    tl.params_by_root_track
        .retain(|_, params| !params.is_empty_project_data());

    // project_scale_notes is a derived cache of base_scale / custom_scale / tempo map and is
    // recomputed on open (see effective_scale_notes in open_project).
    tl.project_scale_notes.clear();

    prepare_source_paths_for_save(tl, project_path)
}

pub fn resolve_source_paths_on_open(
    mut tl: TimelineState,
    project_path: &Path,
) -> (TimelineState, Vec<String>) {
    let dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    let mut missing_files = std::collections::BTreeSet::new();

    for c in tl.clips.iter_mut() {
        for take in &mut c.takes {
            let source_path_raw = take
                .source_path
                .as_ref()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let source_path_relative_raw = take
                .source_path_relative
                .as_ref()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            let mut resolved_absolute: Option<String> = None;
            let mut missing_display_abs: Option<String> = None;

            // Prefer media packaged with this copy over a still-existing temporary original.
            if let Some(rel) = source_path_relative_raw.as_deref() {
                let local = Path::new(rel);
                if local.components().all(|c| {
                    matches!(
                        c,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                }) {
                    for candidate in [
                        dir.join(local),
                        dir.join(normalize_relative_path(rel)),
                        dir.join(normalize_relative_path_nfd(rel)),
                    ] {
                        if candidate.is_file() {
                            take.source_path_relative = candidate
                                .strip_prefix(dir)
                                .ok()
                                .map(|v| v.to_string_lossy().replace('\\', "/"));
                            resolved_absolute = Some(candidate.to_string_lossy().into_owned());
                            break;
                        }
                    }
                }
            }
            if let Some(sp) = source_path_raw
                .as_ref()
                .filter(|_| resolved_absolute.is_none())
            {
                // Read-time remapping of historical absolute paths after the layout migration
                // (`crate::app_paths_migrate`): only old roots known to app_paths are mapped, the
                // mapped file must exist, and nothing is written back.
                let p = crate::app_paths::remap_legacy_app_path(sp)
                    .unwrap_or_else(|| PathBuf::from(sp));
                if p.is_absolute() {
                    let p_text = p.to_string_lossy().to_string();
                    let nfc = PathBuf::from(normalize_text_nfc(&p_text));
                    let nfd = PathBuf::from(normalize_text_nfd(&p_text));
                    if p.exists() {
                        resolved_absolute = Some(p_text);
                    } else if nfc.exists() {
                        resolved_absolute = Some(nfc.to_string_lossy().to_string());
                    } else if nfd.exists() {
                        resolved_absolute = Some(nfd.to_string_lossy().to_string());
                    } else {
                        missing_display_abs = Some(p_text);
                    }
                }
            }

            if resolved_absolute.is_none() {
                if let Some(rel) = source_path_relative_raw.as_ref() {
                    let joined = dir.join(rel);
                    let nfc_rel = normalize_relative_path(rel);
                    let nfd_rel = normalize_relative_path_nfd(rel);
                    let nfc_joined = dir.join(&nfc_rel);
                    let nfd_joined = dir.join(&nfd_rel);
                    if joined.exists() {
                        resolved_absolute = Some(joined.to_string_lossy().to_string());
                    } else if nfc_joined.exists() {
                        resolved_absolute = Some(nfc_joined.to_string_lossy().to_string());
                        take.source_path_relative = Some(nfc_rel);
                    } else if nfd_joined.exists() {
                        resolved_absolute = Some(nfd_joined.to_string_lossy().to_string());
                        take.source_path_relative = Some(nfc_rel);
                    } else if missing_display_abs.is_none() {
                        missing_display_abs = Some(joined.to_string_lossy().to_string());
                    }
                }
            }

            if resolved_absolute.is_none() {
                if let Some(sp) = source_path_raw.as_ref() {
                    let p = PathBuf::from(sp);
                    if !p.is_absolute() {
                        let nfc_rel = normalize_relative_path(sp);
                        let nfd_rel = normalize_relative_path_nfd(sp);
                        let joined = dir.join(p);
                        let nfc_joined = dir.join(&nfc_rel);
                        let nfd_joined = dir.join(&nfd_rel);
                        if joined.exists() {
                            resolved_absolute = Some(joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if nfc_joined.exists() {
                            resolved_absolute = Some(nfc_joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if nfd_joined.exists() {
                            resolved_absolute = Some(nfd_joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if missing_display_abs.is_none() {
                            missing_display_abs = Some(joined.to_string_lossy().to_string());
                        }
                    }
                }
            }

            if let Some(found) = resolved_absolute {
                take.source_path = Some(found);
                if take.source_path_relative.is_none() {
                    take.source_path_relative = source_path_relative_raw;
                }
            } else if let Some(missing_abs) = missing_display_abs {
                take.source_path = Some(missing_abs.clone());
                if take.source_path_relative.is_none() {
                    take.source_path_relative = source_path_relative_raw;
                }
                missing_files.insert(missing_abs);
            }
        }
        // Materialize the resolved active take into the in-memory projection.
        let active_take = c
            .active_take_id
            .as_deref()
            .and_then(|id| c.takes.iter().find(|t| t.id == id))
            .or_else(|| c.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(c);
        }
    }

    (tl, missing_files.into_iter().collect())
}

/// Turn a freshly deserialized `TimelineState` into a session-ready form. The on-disk form
/// (project file / `-UNDO` file) differs from the runtime form (Clip media fields are a
/// projection of the active take), so every "use right after deserialization" path must go
/// through here; project open and operation-record recovery share it.
pub fn finalize_timeline_for_session(
    timeline: crate::state::TimelineState,
    project_path: &Path,
    project_file_version: u32,
) -> (crate::state::TimelineState, Vec<String>) {
    let (mut tl, missing_files) = resolve_source_paths_on_open(timeline, project_path);

    // v3 and earlier: source_end_sec == 0.0 meant "to the end of the source file"; correct it to
    // duration_sec or length_sec. v4+ projects must not be rewritten.
    if project_file_version < 4 {
        for clip in &mut tl.clips {
            if clip.source_end_sec == 0.0 {
                clip.source_end_sec = clip.duration_sec.unwrap_or(clip.length_sec);
            }
        }
    }
    // v4 migration: the "enable loop for new audio blocks" setting becomes the Loop attribute of
    // existing **audio** Clips.
    if project_file_version < 4 {
        let default_loop = crate::config::loop_new_clips_default();
        for clip in &mut tl.clips {
            if clip.source_path.is_some() {
                clip.loop_enabled = default_loop;
            }
        }
    }
    // Normalize the non-Loop stored window (all versions) + take window self-healing.
    for clip in &mut tl.clips {
        crate::state::normalize_nonloop_source_window(clip);
        crate::state::normalize_nonloop_all_take_windows(clip);
    }
    // Write the normalized projection back to the authoritative Take data first.
    tl.sync_clip_takes_from_flat();
    // v8 one-shot migration: the old single gain moves from the take to the item layer, once.
    if project_file_version < 8 {
        for clip in &mut tl.clips {
            clip.migrate_legacy_gain_split();
        }
    }
    // Then materialize Take back into the Clip projection and finish the legacy Fade migration.
    tl.normalize_clip_takes();
    tl.migrate_legacy_common_param_curves();
    // Tension/breath curves present but the switch off: turn the switch on (else the effect is
    // silently lost, see that function). The version number makes it run only once.
    tl.migrate_legacy_breath_separation(project_file_version);
    // Normalize track order (Vec order == display order) and the Tempo Map (sort / clamp / add
    // the 0 point).
    tl.normalize_track_vec();
    tl.normalize_tempo_map();
    // Runtime file metadata (external change detection): not persisted, computed from disk now.
    for clip in &mut tl.clips {
        crate::state::TimelineState::populate_clip_file_metadata(clip);
    }
    tl.sync_clip_takes_from_flat();

    // Load boundary: clear historically mass-forged "user seals" (a user decision without a
    // recorded choice) so they return to "undecided"; independent of the project version.
    let cleared = tl.clear_untrusted_channel_seals();
    if cleared > 0 {
        log::info!("[open_project] cleared {cleared} fabricated channel seal(s) back to undecided");
    }

    (tl, missing_files)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod serialization_tests;

#[cfg(test)]
mod gain_migration_tests {
    use super::*;
    use crate::state::TimelineState;
    use std::path::Path;

    fn legacy_timeline() -> TimelineState {
        let mut tl = TimelineState::default();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(
            Some(track_id),
            Some("legacy".into()),
            Some(0.0),
            Some(1.0),
            None,
        );
        let clip = tl.clips.iter_mut().find(|clip| clip.id == clip_id).unwrap();
        clip.gain = 0.5;
        clip.clip_gain = 1.0;
        clip.sync_take_from_flat();
        tl
    }

    #[test]
    fn a_v7_project_moves_its_single_gain_to_the_item_layer_once() {
        let (tl, _) = finalize_timeline_for_session(legacy_timeline(), Path::new("."), 7);
        let clip = &tl.clips[0];
        assert!((clip.clip_gain - 0.5).abs() < 1e-6);
        assert!((clip.takes[0].gain - 1.0).abs() < 1e-6);
        assert!((clip.gain - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_v8_project_keeps_take_gain_on_the_take_layer() {
        let (tl, _) = finalize_timeline_for_session(legacy_timeline(), Path::new("."), 8);
        let clip = &tl.clips[0];
        assert!((clip.clip_gain - 1.0).abs() < 1e-6);
        assert!((clip.takes[0].gain - 0.5).abs() < 1e-6);
        assert!((clip.gain - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod load_migration_tests;
