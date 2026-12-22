//! Small enums: pitch-analysis algorithm, synthesis pipeline, original-pitch state.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PitchAnalysisAlgo {
    WorldDll,
    #[default]
    NsfHifiganOnnx,
    #[serde(rename = "vslib")]
    VocalShifterVslib,
    None,
    /// An algorithm name this build does **not recognise** (the `#[serde(other)]` fallback,
    /// from an older/newer version or a hand-broken project). It does not mean "no algorithm":
    /// execution semantics come from [`Self::effective`] (default algorithm); every
    /// per-algorithm branch must go through that first.
    #[serde(other)]
    Unknown,
}

impl PitchAnalysisAlgo {
    /// Canonical algorithm id **between frontend/backend and in project files**, identical to
    /// the `snake_case` serde values (`VocalShifterVslib` has an explicit `rename = "vslib"`)
    /// and the frontend `PITCH_ALGO_IDS`; kept in one place.
    pub fn id(&self) -> &'static str {
        match self {
            Self::WorldDll => "world_dll",
            Self::NsfHifiganOnnx => "nsf_hifigan_onnx",
            Self::VocalShifterVslib => "vslib",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a canonical id (tolerating legacy aliases). Unrecognised strings become
    /// [`Self::Unknown`], not the default; the fallback is decided by [`Self::effective`].
    pub fn from_id(id: &str) -> Self {
        match id {
            "world_dll" | "world" => Self::WorldDll,
            "nsf_hifigan_onnx" | "nsf_hifigan" | "onnx" => Self::NsfHifiganOnnx,
            "vslib" | "vocalshifter_vslib" => Self::VocalShifterVslib,
            "none" => Self::None,
            _ => Self::Unknown,
        }
    }

    /// The algorithm this build **actually runs**: unknown falls back to the project default
    /// (`#[default]`), not WORLD (that would silently change the sound while the frontend
    /// dropdown falls back to nsf-hifigan, see `resolveEffectivePitchAlgo`). Render keys,
    /// param tables and the pitch-edit chain must all go through here.
    pub fn effective(&self) -> Self {
        match self {
            Self::Unknown => Self::default(),
            other => other.clone(),
        }
    }
}

/// Synthesis chain type, independent of `PitchAnalysisAlgo`; used for vocoder selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SynthPipelineKind {
    WorldVocoder,
    NsfHifiganOnnx,
    /// VocalShifter vslib native vocoder (Windows only, needs the vslib feature).
    #[cfg(feature = "vslib")]
    VocalShifterVslib,
}

impl SynthPipelineKind {
    /// Infers the synthesis chain from a track's analysis algorithm, normalized through
    /// [`PitchAnalysisAlgo::effective`]. Every variant is listed (no `_`) so a new variant
    /// forces an explicit decision here.
    pub fn from_track_algo(algo: &PitchAnalysisAlgo) -> Self {
        match algo.effective() {
            // `effective()` already maps `Unknown` to the default; listed for exhaustiveness.
            PitchAnalysisAlgo::NsfHifiganOnnx | PitchAnalysisAlgo::Unknown => Self::NsfHifiganOnnx,
            #[cfg(feature = "vslib")]
            PitchAnalysisAlgo::VocalShifterVslib => Self::VocalShifterVslib,
            // WORLD, and `None` (Bypass on the pitch-edit side): `None` clips never enter the
            // processor render path (see `does_clip_need_processor_render`); the kind only
            // affects render keys and param tables, so keep the WORLD mapping.
            PitchAnalysisAlgo::WorldDll | PitchAnalysisAlgo::None => Self::WorldVocoder,
            // The vslib variant does not exist in this build (feature off): Bypass on the
            // pitch-edit side, no processor render; only the param table is affected.
            #[cfg(not(feature = "vslib"))]
            PitchAnalysisAlgo::VocalShifterVslib => Self::WorldVocoder,
        }
    }
}

/// State of the original line (`pitch_orig`). The three states are **derived**, not stored
/// (see `crate::editor::pitch_ledger`; a stored field had no producer and was reset to
/// `Absent` every compose round, leaving the frontend with no dashed line). Only `Absent`
/// may make the render gate wait; `Stale` is drawn and rendered as usual (with a degraded
/// marker) until the next assembly replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OriginalPitchState {
    /// The root has no original-line data at all (never assembled successfully).
    #[default]
    Absent,
    /// The curve matches the current layout.
    Ready,
    /// The curve describes the **previous** layout: drawable and renderable, but the next
    /// assembly must replace it.
    Stale {
        /// When it entered Stale (in-process monotonic ms, diagnostics only).
        since_ms: u64,
    },
}

impl OriginalPitchState {
    pub fn is_stale(self) -> bool {
        matches!(self, Self::Stale { .. })
    }
}

/// In-process monotonic milliseconds (for "how long waited" readings only, never decisions).
pub fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}
