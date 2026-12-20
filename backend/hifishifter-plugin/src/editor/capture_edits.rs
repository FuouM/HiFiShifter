//! User edits of the Capture shape: the payload stored with the VST3 component state.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/capture_edits.md

use hifishifter_kernel::state::model::{PitchAnalysisAlgo, TempoPointData, TrackParamsState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};

/// Magic of a compressed payload; decoding uses it to tell JSON from deflate.
const COMPRESS_MAGIC: &[u8; 4] = b"HFSZ";
/// Compress only above this size: for small payloads the header/CPU cost does not pay off.
const COMPRESS_THRESHOLD: usize = 1024 * 1024;

/// The user-owned settings of one track. The other fields (`id` / `order` / `parent_id`) are
/// projection output and restoring them would make the projection fight the archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CaptureTrackSettings {
    #[serde(default)]
    pub compose_enabled: bool,
    #[serde(default)]
    pub pitch_analysis_algo: PitchAnalysisAlgo,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
}

fn default_volume() -> f32 {
    1.0
}

/// The user-owned part of the timeline in a Capture session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CaptureEdits {
    /// Root track id to curves (`pitch_edit` and all automation curves).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params_by_root_track: BTreeMap<String, TrackParamsState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_scale_notes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_map: Option<Vec<TempoPointData>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub disabled_group_ids: HashSet<String>,
    /// Track id to user settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub track_settings: BTreeMap<String, CaptureTrackSettings>,
    /// Clip/Take to syllable analysis cache. The key is a stable identity (no session
    /// namespace); the value holds source-domain ranges that manual merge records are validated
    /// against, so curves alone are not enough.
    #[serde(
        default,
        with = "crate::state_channel::take_syllable_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub take_syllables:
        BTreeMap<CaptureTakeKey, hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>,
    /// Root track to the Take source-domain parameter block edit set.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_block_edits: BTreeMap<String, hifishifter_kernel::param_blocks::ParamBlockEditSet>,
    /// Take to the GAME initial segmentation baseline.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub game_block_baselines:
        BTreeMap<CaptureTakeKey, hifishifter_kernel::param_blocks::GameBlockBaseline>,
}

pub(crate) type CaptureTakeKey = crate::state_channel::TakeSyllableKey;

impl CaptureEdits {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let json =
            serde_json::to_vec(self).map_err(|error| format!("capture edits encode: {error}"))?;
        if json.len() <= COMPRESS_THRESHOLD {
            return Ok(json);
        }
        let mut encoder = flate2::write::DeflateEncoder::new(
            Vec::with_capacity(json.len() / 3),
            flate2::Compression::fast(),
        );
        encoder
            .write_all(&json)
            .map_err(|error| format!("capture edits compress: {error}"))?;
        let compressed = encoder
            .finish()
            .map_err(|error| format!("capture edits compress: {error}"))?;
        if compressed.len() >= json.len() {
            return Ok(json);
        }
        log::info!(
            "[capture] edits payload compressed {} -> {} byte(s)",
            json.len(),
            compressed.len()
        );
        let mut out = Vec::with_capacity(COMPRESS_MAGIC.len() + compressed.len());
        out.extend_from_slice(COMPRESS_MAGIC);
        out.extend_from_slice(&compressed);
        Ok(out)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let json = if bytes.starts_with(COMPRESS_MAGIC) {
            let mut decoder = flate2::read::DeflateDecoder::new(&bytes[COMPRESS_MAGIC.len()..]);
            let mut out = Vec::new();
            decoder
                .read_to_end(&mut out)
                .map_err(|error| format!("capture edits decompress: {error}"))?;
            out
        } else {
            bytes.to_vec()
        };
        let mut edits: Self = serde_json::from_slice(&json)
            .map_err(|error| format!("capture edits decode: {error}"))?;
        // Normalize at decode: old versions wrote the session namespace into keys, and decoding
        // is the only place covering both new-session and old-session reads of old payloads.
        edits.stabilize();
        Ok(edits)
    }

    /// Strips every session namespace prefix to get process/session-independent stable keys.
    pub(crate) fn stabilize(&mut self) {
        stabilize_map(&mut self.params_by_root_track);
        stabilize_map(&mut self.track_settings);
        stabilize_map(&mut self.param_block_edits);
        let old = std::mem::take(&mut self.take_syllables);
        for (key, analysis) in old {
            self.take_syllables.insert(
                CaptureTakeKey {
                    clip_id: strip_session_namespace(&key.clip_id).to_owned(),
                    take_id: strip_session_namespace(&key.take_id).to_owned(),
                },
                analysis,
            );
        }
        let old = std::mem::take(&mut self.game_block_baselines);
        for (key, baseline) in old {
            self.game_block_baselines.insert(
                CaptureTakeKey {
                    clip_id: strip_session_namespace(&key.clip_id).to_owned(),
                    take_id: strip_session_namespace(&key.take_id).to_owned(),
                },
                baseline,
            );
        }
    }

    /// Binds the stable keys to the current session's namespace: `load_capture_timeline`
    /// rewrites projected timeline ids into it, and keys that do not follow make `kept.get(root)`
    /// miss and curves vanish silently.
    pub(crate) fn bind_to_namespace(&mut self, namespace: &str) {
        bind_map(&mut self.params_by_root_track, namespace);
        bind_map(&mut self.track_settings, namespace);
        bind_map(&mut self.param_block_edits, namespace);
        let old = std::mem::take(&mut self.take_syllables);
        for (key, analysis) in old {
            self.take_syllables.insert(
                CaptureTakeKey {
                    clip_id: bind_key(&key.clip_id, namespace),
                    // `rewrite_ids` rewrites only clip / track / params keys; Capture take ids are
                    // projection-generated and stable across sessions, so no prefix.
                    take_id: key.take_id,
                },
                analysis,
            );
        }
        let old = std::mem::take(&mut self.game_block_baselines);
        for (key, baseline) in old {
            self.game_block_baselines.insert(
                CaptureTakeKey {
                    clip_id: bind_key(&key.clip_id, namespace),
                    take_id: key.take_id,
                },
                baseline,
            );
        }
        // `disabled_group_ids` are not track ids and `rewrite_ids` never rewrites them.
    }
}

/// Extracts the user content from a timeline; `namespace` is the session's temporary prefix,
/// stripped before writing.
pub(crate) fn capture(
    timeline: &hifishifter_kernel::state::TimelineState,
    namespace: &str,
) -> CaptureEdits {
    let mut params_by_root_track = BTreeMap::new();
    for (root, params) in &timeline.params_by_root_track {
        if let Some(compact) = compact_params(params) {
            params_by_root_track.insert(root.clone(), compact);
        }
    }
    let mut edits = CaptureEdits {
        params_by_root_track,
        project_scale_notes: timeline.project_scale_notes.clone(),
        tempo_map: timeline.tempo_map.clone(),
        disabled_group_ids: timeline.disabled_group_ids.clone(),
        track_settings: timeline
            .tracks
            .iter()
            .map(|track| {
                (
                    track.id.clone(),
                    CaptureTrackSettings {
                        compose_enabled: track.compose_enabled,
                        pitch_analysis_algo: track.pitch_analysis_algo.clone(),
                        muted: track.muted,
                        solo: track.solo,
                        volume: track.volume,
                        name: track.name.clone(),
                        color: track.color.clone(),
                    },
                )
            })
            .collect(),
        take_syllables: timeline
            .clips
            .iter()
            .flat_map(|clip| {
                clip.takes.iter().filter_map(move |take| {
                    take.syllable_analysis.clone().map(|analysis| {
                        (
                            CaptureTakeKey {
                                clip_id: clip.id.clone(),
                                take_id: take.id.clone(),
                            },
                            analysis,
                        )
                    })
                })
            })
            .collect(),
        param_block_edits: timeline
            .params_by_root_track
            .iter()
            .filter(|(_, params)| !params.param_block_edits.is_empty())
            .map(|(root, params)| (root.clone(), params.param_block_edits.clone()))
            .collect(),
        game_block_baselines: timeline
            .clips
            .iter()
            .flat_map(|clip| {
                clip.takes.iter().filter_map(move |take| {
                    take.game_block_baseline.clone().map(|baseline| {
                        (
                            CaptureTakeKey {
                                clip_id: clip.id.clone(),
                                take_id: take.id.clone(),
                            },
                            baseline,
                        )
                    })
                })
            })
            .collect(),
    };
    // Strip the current namespace exactly first, then the generic pattern for historical payloads.
    strip_namespace_map(&mut edits.params_by_root_track, namespace);
    strip_namespace_map(&mut edits.track_settings, namespace);
    strip_namespace_map(&mut edits.param_block_edits, namespace);
    let old = std::mem::take(&mut edits.take_syllables);
    for (key, analysis) in old {
        edits.take_syllables.insert(
            CaptureTakeKey {
                clip_id: strip_exact_namespace(&key.clip_id, namespace),
                take_id: strip_exact_namespace(&key.take_id, namespace),
            },
            analysis,
        );
    }
    edits.stabilize();
    edits
}

/// Keeps user data only: analysis products (`pitch_orig` / `tension_orig` / `dyn_orig`) and
/// unedited default curves are dropped (derived arrays are re-analysed from the source PCM and
/// would blow the 64 MiB component-state cap). Only analysis-derived arrays are stripped, never
/// user-editable curves, and this is separate from `compact_params` (see the design notes).
pub(crate) fn strip_derived_curves(params: &TrackParamsState) -> TrackParamsState {
    let mut stripped = params.clone();
    stripped.pitch_orig.clear();
    stripped.tension_orig.clear();
    stripped.dyn_orig.clear();
    stripped.pitch_orig_key = None;
    stripped.dyn_orig_key = None;
    stripped.dyn_orig_source_key = None;
    stripped.pending_pitch_offset = None;
    stripped.param_block_edits = Default::default();
    stripped.param_block_view = None;
    sanitize_curve(&mut stripped.pitch_edit);
    sanitize_curve(&mut stripped.tension_edit);
    for curve in stripped.extra_curves.values_mut() {
        sanitize_curve(curve);
    }
    stripped.extra_curves.retain(|_, curve| !curve.is_empty());
    for value in stripped.extra_params.values_mut() {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    stripped
}

/// The parameter table in the archive: user settings only, no curves written (the single
/// authority of user curves is `target.authority`; see the design notes).
pub(crate) fn persisted_params(
    params: &TrackParamsState,
    keep_analysis_baseline: bool,
) -> TrackParamsState {
    let mut persisted = if keep_analysis_baseline {
        // Keep the analysis baseline when there are edits: cold restore folds `pitch_edit` into an
        // offset from `pitch_orig` / `dyn_orig` (see the design notes).
        let mut keep = params.clone();
        keep.pitch_edit.clear();
        keep.tension_edit.clear();
        keep.extra_curves.clear();
        keep.pitch_edit_user_modified = false;
        keep
    } else {
        strip_derived_curves(params)
    };
    persisted.pitch_edit.clear();
    persisted.tension_edit.clear();
    persisted.extra_curves.clear();
    persisted.pitch_edit_user_modified = false;
    persisted
}

pub(crate) fn compact_params(params: &TrackParamsState) -> Option<TrackParamsState> {
    let mut compact = params.clone();
    compact.pitch_orig.clear();
    compact.tension_orig.clear();
    compact.dyn_orig.clear();
    compact.pitch_orig_key = None;
    compact.dyn_orig_key = None;
    compact.dyn_orig_source_key = None;
    compact.pending_pitch_offset = None;
    compact.param_block_edits = Default::default();
    compact.param_block_view = None;
    sanitize_curve(&mut compact.pitch_edit);
    sanitize_curve(&mut compact.tension_edit);
    for curve in compact.extra_curves.values_mut() {
        sanitize_curve(curve);
    }
    compact.extra_curves.retain(|_, curve| !curve.is_empty());
    for value in compact.extra_params.values_mut() {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    // `pitch_edit_user_modified` false: an analysis-derived default, rebuilt on restore.
    if !params.pitch_edit_user_modified {
        compact.pitch_edit.clear();
    }
    // tension has no user_modified flag: its default is 0.0 (see the resize in `state::model`).
    if compact.tension_edit.iter().all(|value| *value == 0.0) {
        compact.tension_edit.clear();
    }
    (!compact.is_empty_project_data()).then_some(compact)
}

/// Non-finite samples would be written as `null` by `serde_json` and fail `Vec<f32>` parsing on
/// restore; clean before writing so "one analysis anomaly" degrades to "a few samples zeroed".
fn sanitize_curve(curve: &mut [f32]) {
    for sample in curve.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
}

fn strip_namespace_map<V>(map: &mut BTreeMap<String, V>, namespace: &str) {
    if namespace.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        let stable = key.strip_prefix(namespace).unwrap_or(&key).to_owned();
        map.insert(stable, value);
    }
}

fn strip_exact_namespace(key: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        return key.to_owned();
    }
    key.strip_prefix(namespace).unwrap_or(key).to_owned()
}

fn stabilize_map<V>(map: &mut BTreeMap<String, V>) {
    if map.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        map.insert(strip_session_namespace(&key).to_owned(), value);
    }
}

fn bind_map<V>(map: &mut BTreeMap<String, V>, namespace: &str) {
    if map.is_empty() || namespace.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        map.insert(
            format!("{namespace}{}", strip_session_namespace(&key)),
            value,
        );
    }
}

fn bind_key(key: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        return key.to_owned();
    }
    format!("{namespace}{}", strip_session_namespace(key))
}

/// `hfs-ui-{pid}-{n}-{rest}` to `{rest}`; returned unchanged in any other shape. `splitn(3)`
/// eats only the two numeric segments because track ids may contain `-`.
pub(crate) fn strip_session_namespace(key: &str) -> &str {
    let Some(rest) = key.strip_prefix("hfs-ui-") else {
        return key;
    };
    let mut parts = rest.splitn(3, '-');
    let pid = parts.next().unwrap_or_default();
    let seq = parts.next().unwrap_or_default();
    let Some(tail) = parts.next() else {
        return key;
    };
    let numeric =
        |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    if numeric(pid) && numeric(seq) {
        tail
    } else {
        key
    }
}

/// Overlays the user content onto a timeline, overwriting only the keys the payload carries
/// (overlay, not replace, so a restore does not empty the projected track set). Used by tests
/// only: production goes through [`apply_project_state`] so curves pass `ensure_params_for_root`
/// (see `EditorSession::load_capture_timeline`).
#[cfg(test)]
pub(crate) fn apply(timeline: &mut hifishifter_kernel::state::TimelineState, edits: &CaptureEdits) {
    for (root, params) in &edits.params_by_root_track {
        timeline
            .params_by_root_track
            .insert(root.clone(), params.clone());
    }
    apply_project_state(timeline, edits);
}

/// Overlays only the non-curve user content (scale / Tempo Map / private groups / track
/// settings); curves go into `kept` and pass the normalization of `ensure_params_for_root`,
/// otherwise a curve of the wrong length would be drawn past the project end.
pub(crate) fn apply_project_state(
    timeline: &mut hifishifter_kernel::state::TimelineState,
    edits: &CaptureEdits,
) {
    if !edits.project_scale_notes.is_empty() {
        timeline.project_scale_notes = edits.project_scale_notes.clone();
    }
    if edits.tempo_map.is_some() {
        timeline.tempo_map = edits.tempo_map.clone();
    }
    timeline
        .disabled_group_ids
        .extend(edits.disabled_group_ids.iter().cloned());
    for (key, analysis) in &edits.take_syllables {
        let Some(clip) = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == key.clip_id)
        else {
            continue;
        };
        let Some(take) = clip.takes.iter_mut().find(|take| take.id == key.take_id) else {
            continue;
        };
        take.syllable_analysis = Some(analysis.clone());
    }
    // Merge/split intents are restored per root, even before the root has a curve entry;
    // `ensure_params_for_root` keeps them afterwards.
    for (root, block_edits) in &edits.param_block_edits {
        let entry = timeline
            .params_by_root_track
            .entry(root.clone())
            .or_default();
        entry.param_block_edits = block_edits.clone();
        entry.param_block_view = None;
    }
    for (key, baseline) in &edits.game_block_baselines {
        let Some(clip) = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == key.clip_id)
        else {
            continue;
        };
        let Some(take) = clip.takes.iter_mut().find(|take| take.id == key.take_id) else {
            continue;
        };
        take.game_block_baseline = Some(baseline.clone());
    }
    for track in &mut timeline.tracks {
        let Some(settings) = edits.track_settings.get(&track.id) else {
            continue;
        };
        track.compose_enabled = settings.compose_enabled;
        track.pitch_analysis_algo = settings.pitch_analysis_algo.clone();
        track.muted = settings.muted;
        track.solo = settings.solo;
        track.volume = settings.volume;
        if !settings.name.is_empty() {
            track.name = settings.name.clone();
        }
        if !settings.color.is_empty() {
            track.color = settings.color.clone();
        }
    }
}

#[cfg(test)]
mod tests;
