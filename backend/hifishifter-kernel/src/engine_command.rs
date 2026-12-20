//! Command vocabulary between the kernel and the device layer.
//!
//! Design notes: docs/backend/hifishifter-kernel/engine_command.md

use crate::metronome::{MetronomeClick, MetronomeConfig};
use crate::state::TimelineState;
use crate::time_stretch::UserStretchAlgorithm;
use std::path::PathBuf;
use std::sync::Arc;

/// Decode cache key: source path + target sample rate.
pub type AudioKey = (PathBuf, u32);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StretchKey {
    pub path: PathBuf,
    pub out_rate: u32,
    pub algorithm: UserStretchAlgorithm,
    /// Kept for `Hash` compatibility; fixed at 0.
    pub bpm_q: u32,
    pub trim_start_q: i64,
    pub trim_end_q: i64,
    pub playback_rate_q: u32,
}

/// Target layer of one gain audition. Audition frames store the absolute audible gain per clip
/// index, so 0 / negative takes are directly expressible (a delta is undefined at 0 and inversion).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    // `rename_all` only renames the enum variants; struct-variant fields need
    // their own rename rule. The frontend payloads use camelCase (`clipId`,
    // `fadeInSec`, `trackId`, `paramId`, `volumeCurveWindow`, ...), so without
    // this every live audition request failed deserialization with
    // "missing field `clip_id`" while the frontend swallowed the error.
    rename_all_fields = "camelCase"
)]
pub enum GainPreviewTarget {
    Clip {
        clip_id: String,
        #[serde(default)]
        item_gain: Option<f32>,
        #[serde(default)]
        take_gain: Option<f32>,
        #[serde(default)]
        fade_in_sec: Option<f64>,
        #[serde(default)]
        fade_out_sec: Option<f64>,
        #[serde(default)]
        fade_in_shape: Option<f64>,
        #[serde(default)]
        fade_in_dir: Option<f64>,
        #[serde(default)]
        fade_out_shape: Option<f64>,
        #[serde(default)]
        fade_out_dir: Option<f64>,
        /// Volume automation window (clip-level override).
        #[serde(default)]
        volume_curve_window: Option<VolumeCurveWindow>,
    },
    Track {
        track_id: String,
        volume: f32,
    },
    /// Parameter curve window of a root track (volume automation is track-level, not per clip).
    TrackCurve {
        track_id: String,
        param_id: String,
        window: VolumeCurveWindow,
    },
}

/// One window override of a parameter curve (absolute project frames).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeCurveWindow {
    pub start_frame: usize,
    #[serde(default = "default_curve_stride")]
    pub stride: usize,
    pub values: Vec<f32>,
}

fn default_curve_stride() -> usize {
    1
}

/// Commands between the kernel and the device layer. Pure data, no host handles.
pub enum EngineCommand {
    UpdateTimeline(TimelineState),
    SeekSec {
        sec: f64,
    },
    /// Starts timeline playback from absolute seconds (seek + set_playing atomically).
    /// `sec = None` means "start from the engine's real position in command order": it resolves
    /// only after the worker applied every earlier command (SeekSec / UpdateTimeline ...). The
    /// IPC thread's atomic read is the stale value from before unapplied commands, and starting
    /// there would override a queued SeekSec and drag the cursor back. The caller confirms the
    /// current session target is the timeline (a file preview's base is a file-domain offset and
    /// lacks this semantics).
    PlayFrom {
        sec: Option<f64>,
    },
    SetPlaying {
        playing: bool,
        target: Option<String>,
    },
    PlayFile {
        path: PathBuf,
        offset_sec: f64,
        target: String,
    },
    /// The system default output device (or its default format) changed; the worker re-queries
    /// cpal itself. `force` skips the "identity unchanged, do not rebuild" check and rebuilds the
    /// stream once: the RT-side `err_fn` (`RtFault::StreamError`) and the retry after a failed
    /// switch use it, because after an unplug the replacement device can have exactly the old
    /// identity, and an identity check would never rebuild ("UI plays, permanently silent").
    DefaultOutputDeviceChanged {
        force: bool,
    },
    StretchReady {
        key: StretchKey,
    },
    AudioReady {
        key: AudioKey,
    },
    /// Clip pitch MIDI async precompute finished; triggers a snapshot rebuild.
    ClipPitchReady {
        clip_id: String,
    },
    /// Asks the worker to submit a background analysis job for "dynamics (DYN)". The command
    /// layer cannot reach the sender the worker holds, which `schedule_clip_pitch_jobs` needs;
    /// and dynamics is a mix-level parameter that tracks without synthesis need too, so it cannot
    /// hang on the pitch scheduling (gated by compose_enabled).
    ScheduleDynLevelAnalysis,
    /// Asks the worker to submit the missing per-clip pitch analysis jobs for the current
    /// timeline. MCP `hfs_wait_ready(trigger_analysis=true)` needs real analysis jobs started,
    /// not just a synchronous assembly of the existing cache (per-clip analysis needs the
    /// worker's command sender).
    SchedulePitchAnalysis,
    /// Transient audition frames while dragging gain: no timeline lock, no undo, no big snapshot
    /// rebuild.
    SetGainPreview {
        gesture_id: String,
        seq: u64,
        targets: Vec<GainPreviewTarget>,
    },
    /// Gesture ended/cancelled: clears only the preview of that name, so a late clear cannot hit
    /// a new gesture.
    ClearGainPreview {
        gesture_id: String,
    },
    /// Invalidates the decode and stretch caches of a source path (called when the file is
    /// replaced).
    EvictSourcePath {
        path: String,
    },
    /// Updates the metronome configuration (on/off / volume / subdivision / accent / timbre).
    SetMetronome {
        config: MetronomeConfig,
    },
    /// Swaps in the metronome click table (pre-expanded by the command layer from the project
    /// Tempo Map + grid).
    SetMetronomeSchedule {
        clicks: Arc<Vec<MetronomeClick>>,
    },
    /// The render result changed (sent by the render thread): sent right after each clip is
    /// processed (written to cache, or cache hit with its key registered); the worker rebuilds
    /// the snapshot from the current last_timeline. This is the only mechanism that releases
    /// "wait in place for rendering": the producer publishes, the worker swaps in the new
    /// snapshot, and the RT callback re-decides on the next block, with no observation window or
    /// ordering race.
    RenderedClipsChanged,
    Stop,
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Commands must be deliverable across threads to the device worker: `EngineCommand` is the
    /// only kernel -> device channel, and one non-`Send` variant (`Rc`, raw pointer) breaks it.
    #[test]
    fn commands_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<EngineCommand>();
    }

    /// Frontend `GainAudition` payloads use camelCase field names. The serde
    /// contract must accept them; `rename_all` on the enum alone only covers
    /// variant names, not struct-variant fields.
    #[test]
    fn gain_preview_targets_accept_frontend_camel_case_payloads() {
        let clip: GainPreviewTarget = serde_json::from_value(serde_json::json!({
            "kind": "clip",
            "clipId": "clip-1",
            "itemGain": 0.5,
            "fadeInSec": 0.1,
            "fadeOutSec": 0.2,
            "fadeInShape": 1.0,
            "fadeInDir": 0.25,
            "volumeCurveWindow": {
                "startFrame": 10,
                "stride": 2,
                "values": [0.5, 0.75]
            }
        }))
        .expect("clip target must deserialize");
        match clip {
            GainPreviewTarget::Clip {
                clip_id,
                item_gain,
                fade_in_sec,
                fade_out_sec,
                volume_curve_window,
                ..
            } => {
                assert_eq!(clip_id, "clip-1");
                assert_eq!(item_gain, Some(0.5));
                assert_eq!(fade_in_sec, Some(0.1));
                assert_eq!(fade_out_sec, Some(0.2));
                let window = volume_curve_window.expect("curve window");
                assert_eq!(window.start_frame, 10);
                assert_eq!(window.stride, 2);
                assert_eq!(window.values, vec![0.5, 0.75]);
            }
            other => panic!("unexpected target: {other:?}"),
        }

        let track: GainPreviewTarget = serde_json::from_value(serde_json::json!({
            "kind": "track",
            "trackId": "track-1",
            "volume": 0.25
        }))
        .expect("track target must deserialize");
        match track {
            GainPreviewTarget::Track { track_id, volume } => {
                assert_eq!(track_id, "track-1");
                assert_eq!(volume, 0.25);
            }
            other => panic!("unexpected target: {other:?}"),
        }

        let curve: GainPreviewTarget = serde_json::from_value(serde_json::json!({
            "kind": "trackCurve",
            "trackId": "track-1",
            "paramId": "volume",
            "window": { "startFrame": 0, "values": [1.0] }
        }))
        .expect("track curve target must deserialize");
        match curve {
            GainPreviewTarget::TrackCurve {
                track_id,
                param_id,
                window,
            } => {
                assert_eq!(track_id, "track-1");
                assert_eq!(param_id, "volume");
                assert_eq!(window.values, vec![1.0]);
                assert_eq!(window.stride, 1);
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }
}
