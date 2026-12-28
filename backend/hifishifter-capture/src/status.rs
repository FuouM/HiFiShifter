//! Wire shape of `capture_status`, shared by both plugin formats.
//!
//! Design notes: docs/backend/hifishifter-capture/status.md

use crate::{CaptureSpan, CaptureStatus, CaptureStore};
use serde_json::{json, Value};

/// Readings only the format shell knows.
pub struct StatusExtras<'a> {
    /// Whether the host is **currently** supplying audio through ARA (Capture does not apply).
    pub ara_bound: bool,
    /// Which version is audible now (a `CaptureOutput::as_str` value).
    pub output: &'a str,
    /// Block-level diagnostics (counters plus capture-side lookbehind result). The trace
    /// itself uses a separate command.
    pub block_diagnostics: Value,
    /// The host's UI cursor in project frames: `max(0, positionFrame - ui_playhead_offset)`. The
    /// capture band ends here, not at `positionFrame` (the content write head). The shell converts,
    /// since only it can read the host. `None` (not given) publishes `positionFrame`.
    pub ui_playhead_frame: Option<i64>,
}

/// One capture span as the JSON the frontend reads. All frames stay in the project content domain,
/// like the final clip: `CaptureSpan.runs` is mapped to project positions already, so subtracting
/// the playhead offset would draw the band before 0.
fn capture_json(capture: &CaptureSpan, ui_playhead_frame: Option<i64>) -> Value {
    // A run list, not just the union: the union would draw "jump to 30 s and keep recording"
    // as one continuous band.
    let runs: Vec<Value> = capture
        .runs
        .iter()
        .map(|run| {
            json!({
                "startFrame": run.start,
                "endFrame": run.end,
            })
        })
        .collect();
    // Same domain and moment as `positionFrame`; the difference is the host's `ui_playhead_offset`.
    // Without it the write head stands in, as before (the frontend warns once, see
    // captureRange.ts).
    let ui_playhead_frame = ui_playhead_frame.unwrap_or(capture.position_frame).max(0);
    json!({
        "startFrame": capture.start_frame,
        "endFrame": capture.end_frame,
        "positionFrame": capture.position_frame,
        "uiPlayheadFrame": ui_playhead_frame,
        "blockFrames": capture.block_frames,
        "sampleRate": capture.sample_rate,
        "runs": runs,
    })
}

/// Renders [`CaptureStatus`] as the JSON the frontend reads.
pub fn status_json(store: &CaptureStore, extras: StatusExtras<'_>) -> Value {
    let status: CaptureStatus = store.status();
    status_json_from(store, &status, extras)
}

/// Same as [`status_json`] for a snapshot the caller took, so that it can convert
/// `ui_playhead_frame` from the same one. A second snapshot may already be a block later.
pub fn status_json_from(
    store: &CaptureStore,
    status: &CaptureStatus,
    extras: StatusExtras<'_>,
) -> Value {
    let recording = status.recording.map(|recording| {
        json!({
            "capturedFrames": recording.captured_frames,
            "sealedSegments": recording.sealed_segments,
            "position": recording.position,
            "peak": [recording.peak[0], recording.peak[1]],
            "gaps": recording.gaps,
            "spares": recording.spares,
        })
    });
    // Publish how far recording has grown so the UI shows live progress; the frontend draws
    // the band, this supplies the geometry.
    let capture = status
        .capture
        .as_ref()
        .map(|capture| capture_json(capture, extras.ui_playhead_frame));
    // Report "captured but no content" separately: a fully silent recording yields no clips
    // (see the status docs page).
    let material = status.material.map(|material| {
        json!({
            "clips": material.clips,
            "capturedFrames": material.captured_frames,
            "coveredFrames": material.covered_frames,
            "spannedFrames": material.spanned_frames,
            "sampleRate": material.sample_rate,
            "silent": material.is_silent(),
        })
    });
    let takes = status
        .takes
        .iter()
        .map(|take| {
            json!({
                "id": take.id,
                "active": take.active,
                "clips": take.clips,
                "startSec": take.span_sec.map(|span| span.0),
                "endSec": take.span_sec.map(|span| span.1),
            })
        })
        .collect::<Vec<_>>();
    // Audio listed in the manifest but absent locally (sidecars do not travel with a copied
    // project); the UI must say which takes are lost and for how long.
    let missing = store
        .missing_captures()
        .into_iter()
        .map(|entry| {
            let rate = if entry.sample_rate > 0 {
                entry.sample_rate as f64
            } else {
                1.0
            };
            json!({
                "id": entry.id,
                "frames": entry.frames,
                "seconds": entry.frames as f64 / rate,
                "startSec": entry.start_sec,
                "endSec": entry.end_sec,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "state": status.state,
        "phase": status.phase,
        "missingTakes": missing,
        // "Standby" is separate from "recording": armed but host not playing yet.
        "standby": status.standby,
        "recording": recording,
        "capture": capture,
        "material": material,
        "hasMaterial": status.has_material,
        "span": status.span.map(|span| json!({
            "startFrame": span.start_frame,
            "endFrame": span.end_frame,
            "sampleRate": span.sample_rate,
        })),
        "options": {
            "maxDurationSec": status.options.max_duration_sec,
            "segmentSec": status.options.segment_sec,
            "monitor": status.options.monitor,
            "outsidePassthrough": status.options.outside_passthrough,
        },
        "takeCount": status.take_count,
        "activeTake": status.active_take,
        "takes": takes,
        // These three are "observed", not "declared": hosts never declare what they do.
        // The frontend picks its guidance text from them.
        "sawContext": status.saw_context,
        "sawInput": status.saw_input,
        "sawOffline": status.saw_offline,
        // The only hard precondition is a project position (audio is aligned by project
        // frame). `host_ready` also counts: some hosts (REAPER's CLAP path) send no audio
        // block while stopped, so "position seen" alone would leave the record button grey.
        "canCapture": status.saw_context || status.host_ready,
        // Whether the host is playing right now (explains "armed but no audio").
        "hostPlaying": status.host_playing,
        // Host runs this instance in 64-bit float: the plugin is silent by design.
        "unsupportedPrecision": status.unsupported_precision,
        // Warn before the duration limit: reaching it stops recording by itself.
        "limitWarning": status.limit_warning,
        // Why the last recording stopped by itself (`null` = never, or the user stopped it).
        "stoppedReason": status.stopped_reason,
        // Which version is audible now: the user cannot tell processed, raw and host audio
        // apart by ear.
        "output": extras.output,
        "blockDiagnostics": extras.block_diagnostics,
        // Host is supplying audio through ARA (Capture does not apply).
        "araBound": extras.ara_bound,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The fixture really wants a single contiguous range.
    #[allow(clippy::single_range_in_vec_init)]
    fn span() -> CaptureSpan {
        CaptureSpan {
            start_frame: 0,
            end_frame: 48_000,
            position_frame: 48_000,
            block_frames: 848,
            sample_rate: 48_000,
            // One continuous span.
            runs: vec![0..48_000],
        }
    }

    /// The capture band stays in the project content domain: published as stored, never shifted by
    /// the playhead offset (VEGAS, offset 16822: 0..48000 was published as -16822..31178).
    #[test]
    fn capture_geometry_stays_in_the_project_content_domain() {
        let stored = span();
        let published = capture_json(&stored, None);
        assert_eq!(published["startFrame"].as_i64(), Some(stored.start_frame));
        assert_eq!(published["endFrame"].as_i64(), Some(stored.end_frame));
        assert_eq!(
            published["positionFrame"].as_i64(),
            Some(stored.position_frame)
        );
        assert_eq!(
            published["runs"][0]["startFrame"].as_i64(),
            Some(stored.runs[0].start)
        );
        assert_eq!(
            published["runs"][0]["endFrame"].as_i64(),
            Some(stored.runs[0].end)
        );
        assert_eq!(published["startFrame"].as_i64(), Some(0));
        assert_eq!(
            published["startFrame"].as_i64().unwrap(),
            published["runs"][0]["startFrame"].as_i64().unwrap()
        );
        assert_eq!(
            published["startFrame"].as_i64().unwrap()
                - published["runs"][0]["startFrame"].as_i64().unwrap(),
            0,
            "捕获带起点必须等于存储的工程帧，不能提前"
        );
    }

    /// A start other than zero is published as it is, like the clip after stopping.
    #[test]
    fn a_non_zero_capture_start_is_published_verbatim() {
        let stored = CaptureSpan {
            start_frame: 348_000,
            end_frame: 396_000,
            position_frame: 396_000,
            block_frames: 848,
            sample_rate: 48_000,
            runs: vec![348_000..396_000],
        };
        let published = capture_json(&stored, None);
        assert_eq!(published["startFrame"].as_i64(), Some(348_000));
        assert_eq!(published["positionFrame"].as_i64(), Some(396_000));
        assert_eq!(published["runs"][0]["startFrame"].as_i64(), Some(348_000));
        assert_eq!(published["runs"][0]["endFrame"].as_i64(), Some(396_000));
    }

    /// `uiPlayheadFrame` is the presented frontier of the same snapshot (VEGAS: write head 48000,
    /// cursor 31178). The write head and the runs don't change.
    #[test]
    fn ui_playhead_frame_is_the_presented_frontier_of_the_same_snapshot() {
        let stored = span();
        let published = capture_json(&stored, Some(31_178));
        assert_eq!(published["positionFrame"].as_i64(), Some(48_000));
        assert_eq!(published["uiPlayheadFrame"].as_i64(), Some(31_178));
        assert_eq!(
            published["positionFrame"].as_i64().unwrap()
                - published["uiPlayheadFrame"].as_i64().unwrap(),
            16_822,
            "两者之差就是宿主的 ui_playhead_offset"
        );
        assert_eq!(
            published["runs"][0]["endFrame"].as_i64(),
            Some(48_000),
            "写头不是光标：runs 的右缘仍在内容帧域"
        );
    }

    /// Without a host offset both numbers are equal, also when the caller gives none.
    #[test]
    fn ui_playhead_frame_equals_the_write_head_without_a_host_offset() {
        let stored = span();
        let corrected = capture_json(&stored, Some(stored.position_frame));
        assert_eq!(corrected["uiPlayheadFrame"], corrected["positionFrame"]);
        let legacy = capture_json(&stored, None);
        assert_eq!(legacy["uiPlayheadFrame"], legacy["positionFrame"]);
    }

    /// A negative frontier is clamped to 0.
    #[test]
    fn a_negative_ui_playhead_frame_is_clamped_to_zero() {
        let published = capture_json(&span(), Some(-16_822));
        assert_eq!(published["uiPlayheadFrame"].as_i64(), Some(0));
        assert_eq!(published["positionFrame"].as_i64(), Some(48_000));
    }
}
