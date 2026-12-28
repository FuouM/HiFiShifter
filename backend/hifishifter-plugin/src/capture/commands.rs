//! Capture commands: the single entry for UI-driven recording and take management.
//!
//! Design notes: docs/backend/hifishifter-plugin/capture/commands.md

use crate::render::extension::ExtensionOwner;
use hifishifter_capture::CaptureOptions;
use serde_json::{json, Value};
use std::sync::Arc;

/// Whether the command belongs to Capture; the view layer intercepts it accordingly.
pub(crate) fn is_capture_command(command: &str) -> bool {
    command.starts_with("capture_")
}

/// Handles one Capture command; the caller must confirm [`is_capture_command`] first.
pub(crate) fn handle(
    owner: &Arc<ExtensionOwner>,
    command: &str,
    args: &Value,
) -> Result<Value, String> {
    let capture = owner.capture();
    match command {
        "capture_status" => Ok(status_json(owner)),
        // The whole block-level trace ring, pulled on demand (an explicit user action).
        "capture_block_trace" => Ok(owner.block_diagnostics_json(256)),
        "capture_start" => {
            // Refuse first: with audio already delivered through ARA, recording the input bus is a
            // second source that would overwrite it.
            if owner.is_ara_bound() {
                return Err("capture_not_applicable_ara".into());
            }
            owner.end_processing_pass();
            capture.start()?;
            owner.reset_transport_session("capture_start");
            Ok(status_json(owner))
        }
        "capture_stop" => {
            // Leave one line for the user action: a stop by the user, an automatic close after
            // the host stopped, and the cap look identical in the UI.
            log::warn!("[capture] capture_stop command (user action)");
            let take = capture.stop()?;
            owner.end_processing_pass();
            owner.reset_transport_session("capture_stop");
            // Re-project and queue one synthesis right away: the user expects the processed
            // result after pressing stop.
            owner.request_capture_reload();
            Ok(json!({ "take": take, "status": status_json(owner) }))
        }
        "capture_cancel" => {
            capture.cancel();
            owner.end_processing_pass();
            owner.reset_transport_session("capture_cancel");
            Ok(status_json(owner))
        }
        "capture_clear" => {
            capture.clear();
            owner.end_processing_pass();
            owner.reset_transport_session("capture_clear");
            // The timeline must empty too (or the UI keeps the deleted clips).
            owner.request_capture_reload();
            Ok(status_json(owner))
        }
        "capture_delete_take" => {
            let id = args["takeId"]
                .as_u64()
                .ok_or("capture_delete_take needs a numeric takeId")?;
            capture.delete_take(id)?;
            // Timeline, raw tape and synthesis results must follow: the deleted take may be the
            // active one.
            owner.request_capture_reload();
            Ok(status_json(owner))
        }
        "capture_set_options" => {
            let current = capture.options();
            capture.set_options(CaptureOptions {
                max_duration_sec: args["maxDurationSec"]
                    .as_f64()
                    .unwrap_or(current.max_duration_sec),
                segment_sec: args["segmentSec"].as_f64().unwrap_or(current.segment_sec),
                monitor: args["monitor"].as_bool().unwrap_or(current.monitor),
                outside_passthrough: args["outsidePassthrough"]
                    .as_bool()
                    .unwrap_or(current.outside_passthrough),
            });
            Ok(status_json(owner))
        }
        other => Err(format!("unknown capture command: {other}")),
    }
}

/// The wire shape of the status (camelCase like the bootstrap and command payloads).
/// `ara_bound` lets the UI say "this host does not need Capture" because the entry is always
/// visible (see `captureEntry`).
fn status_json(owner: &Arc<ExtensionOwner>) -> Value {
    // The CLAP shell returns the same JSON; only the ARA binding, the output verdict and the block
    // diagnostics are this shell's. One snapshot for both numbers: `uiPlayheadFrame` must be of the
    // same moment as `positionFrame`, or they drift apart by a block.
    let store = owner.capture();
    let status = store.status();
    let ui_playhead_frame = status.capture.as_ref().map(|capture| {
        capture
            .position_frame
            .saturating_sub(owner.ui_playhead_offset())
            .max(0)
    });
    hifishifter_capture::status::status_json_from(
        store,
        &status,
        hifishifter_capture::status::StatusExtras {
            ara_bound: owner.is_ara_bound(),
            output: owner.capture_output().as_str(),
            block_diagnostics: owner.block_diagnostics_json(0),
            ui_playhead_frame,
        },
    )
}

#[cfg(test)]
mod tests;
