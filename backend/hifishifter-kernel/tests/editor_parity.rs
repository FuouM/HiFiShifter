//! App / plugin parity for the shared edit operations (`kernel::editor::edit_ops`, P6).
//!
//! The app (`src-tauri`) and the plugin (`hifishifter-plugin`) are separate crates, so no test
//! can run both command paths side by side. This test checks the next best thing from the
//! sources: every command listed below reaches the shared kernel function on both sides, and
//! the inline copies it replaced do not come back. The behavior of the shared functions is
//! pinned by their unit tests; deliberate differences around them are listed in
//! `edit_ops::INTENDED_DIFFERENCES` and must name a command from this table.

use hifishifter_kernel::editor::edit_ops::INTENDED_DIFFERENCES;
use std::path::{Path, PathBuf};

fn backend_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn source(relative: &str) -> String {
    let path = backend_root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// One shared operation: the command, the kernel function both sides must reach, and where.
struct SharedOp {
    command: &'static str,
    /// (file relative to `backend/`, text that shows the call).
    callers: &'static [(&'static str, &'static str)],
    /// (file, text of the replaced inline copy) that must stay gone.
    gone: &'static [(&'static str, &'static str)],
}

const SHARED_OPS: &[SharedOp] = &[
    SharedOp {
        command: "set_track_state",
        callers: &[
            // App: `commands/timeline.rs` calls `TimelineState::set_track_state`, which applies
            // the shared patch.
            ("src-tauri/src/commands/timeline.rs", "tl.set_track_state("),
            (
                "hifishifter-kernel/src/state/tracks.rs",
                "edit_ops::TrackMixPatch {",
            ),
            (
                "hifishifter-plugin/src/editor/commands.rs",
                "edit_ops::TrackMixPatch {",
            ),
            // Plugin history restore of the same fields.
            (
                "hifishifter-plugin/src/editor/commands.rs",
                "TrackMixPatch::from_track(old)",
            ),
        ],
        gone: &[(
            "hifishifter-plugin/src/editor/commands.rs",
            "track.pitch_analysis_algo = old.pitch_analysis_algo.clone();",
        )],
    },
    SharedOp {
        command: "set_midi_pitch_source",
        callers: &[
            (
                "hifishifter-kernel/src/state/takes.rs",
                "edit_ops::apply_pitch_source_update(",
            ),
            (
                "hifishifter-kernel/src/state/midi.rs",
                "edit_ops::check_pitch_source_update(",
            ),
            (
                "hifishifter-plugin/src/editor/gui/client.rs",
                "edit_ops::apply_pitch_source_update(",
            ),
        ],
        gone: &[(
            "hifishifter-plugin/src/editor/gui/client.rs",
            "\"error\":\"midi_pitch_source_invalid_index\"",
        )],
    },
    SharedOp {
        command: "set_midi_preview",
        callers: &[
            (
                "src-tauri/src/commands/midi.rs",
                "edit_ops::preview_patch_from_wire(",
            ),
            (
                "hifishifter-plugin/src/editor/commands.rs",
                "edit_ops::preview_patch_from_wire(",
            ),
        ],
        gone: &[
            ("src-tauri/src/commands/midi.rs", "\"soft_sine\" =>"),
            (
                "hifishifter-plugin/src/editor/commands.rs",
                "\"soft_sine\" =>",
            ),
        ],
    },
];

#[test]
fn both_sides_reach_the_shared_edit_ops() {
    let mut problems = Vec::new();
    for op in SHARED_OPS {
        for (file, needle) in op.callers {
            if !source(file).contains(needle) {
                problems.push(format!(
                    "{}: {file} no longer contains `{needle}`",
                    op.command
                ));
            }
        }
        for (file, needle) in op.gone {
            if source(file).contains(needle) {
                problems.push(format!(
                    "{}: {file} has its inline copy back (`{needle}`)",
                    op.command
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_intended_difference_belongs_to_a_shared_op() {
    let commands: Vec<&str> = SHARED_OPS.iter().map(|op| op.command).collect();
    assert!(!INTENDED_DIFFERENCES.is_empty());
    for difference in INTENDED_DIFFERENCES {
        assert!(
            commands.contains(&difference.command),
            "{} is listed as an intended difference but is not a shared op",
            difference.command
        );
        assert!(!difference.app.is_empty() && !difference.plugin.is_empty());
    }
}
