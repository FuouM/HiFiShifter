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
    /// **UI playhead correction** in frames: how far the host feed position leads its own
    /// cursor. Measured by the shell during audio; see docs/backend/hifishifter-capture/status.md.
    pub ui_playhead_offset: i64,
}

/// Renders a capture span as the JSON the frontend reads, shifting frame numbers from the
/// feed domain into the **host cursor domain** (display values only; tape and material
/// project positions are unchanged). See docs/backend/hifishifter-capture/status.md.
fn capture_json(capture: &CaptureSpan, ui_playhead_offset: i64) -> Value {
    let to_ui = |frame: i64| frame.saturating_sub(ui_playhead_offset);
    // A run list, not just the union: the union would draw "jump to 30 s and keep recording"
    // as one continuous band.
    let runs: Vec<Value> = capture
        .runs
        .iter()
        .map(|run| {
            json!({
                "startFrame": to_ui(run.start),
                "endFrame": to_ui(run.end),
            })
        })
        .collect();
    json!({
        "startFrame": to_ui(capture.start_frame),
        "endFrame": to_ui(capture.end_frame),
        "positionFrame": to_ui(capture.position_frame),
        "blockFrames": capture.block_frames,
        "sampleRate": capture.sample_rate,
        "runs": runs,
    })
}

/// Renders [`CaptureStatus`] as the JSON the frontend reads.
pub fn status_json(store: &CaptureStore, extras: StatusExtras<'_>) -> Value {
    let status: CaptureStatus = store.status();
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
        .map(|capture| capture_json(capture, extras.ui_playhead_offset));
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
            start_frame: 480_000,
            end_frame: 528_000,
            position_frame: 528_000,
            block_frames: 848,
            sample_rate: 48_000,
            // One contiguous capture run (the fixture covers only the single-run shape).
            runs: vec![480_000..528_000],
        }
    }

    /// The capture band is display-only: frames shift from the feed domain to the host cursor
    /// domain and the length is unchanged (otherwise the red band drifts right, +0.3 s seen).
    #[test]
    fn capture_geometry_is_shifted_into_the_host_cursor_domain() {
        let lead = 14_400_i64; // 0.3 s @ 48 kHz
        let published = capture_json(&span(), lead);
        assert_eq!(published["startFrame"].as_i64(), Some(465_600));
        assert_eq!(published["endFrame"].as_i64(), Some(513_600));
        assert_eq!(published["positionFrame"].as_i64(), Some(513_600));
        assert_eq!(published["runs"][0]["startFrame"].as_i64(), Some(465_600));
        assert_eq!(published["runs"][0]["endFrame"].as_i64(), Some(513_600));
        // Length is preserved: shifting is not trimming.
        let stored_len = span().end_frame - span().start_frame;
        assert_eq!(
            published["runs"][0]["endFrame"].as_i64().unwrap()
                - published["runs"][0]["startFrame"].as_i64().unwrap(),
            stored_len
        );
    }

    /// Hosts without a render lead (REAPER, first playback) keep the feed-domain values.
    #[test]
    fn zero_offset_keeps_the_feed_domain() {
        let published = capture_json(&span(), 0);
        assert_eq!(published["positionFrame"].as_i64(), Some(528_000));
        assert_eq!(published["runs"][0]["startFrame"].as_i64(), Some(480_000));
    }
}
