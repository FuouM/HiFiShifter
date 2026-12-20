# editor/edit_ops.rs

Source: `backend/hifishifter-kernel/src/editor/edit_ops.rs`

Edit operations the standalone app and the plugin both perform, written once (refactor plan P6).

## What is shared

| Command | Shared function | App | Plugin |
|---|---|---|---|
| `set_track_state` | `TrackMixPatch::apply` (and `from_track` for the plugin's history restore) | `TimelineState::set_track_state` | `editor/commands.rs` |
| `set_midi_pitch_source` | `apply_pitch_source_update` / `check_pitch_source_update` | `TimelineState::set_midi_pitch_source` / `validate_midi_pitch_source` | `editor/gui/client.rs` (host content) |
| `set_midi_preview` | `preview_patch_from_wire` | `commands/midi.rs` | `editor/commands.rs` |

Each function is the pure state change; the callers keep their effects (checkpoint, publish,
dirty flag, `EditState` mirror, host write-back).

## Intended differences

`INTENDED_DIFFERENCES` lists what deliberately differs around these operations (volume policy,
host-owned track fields, where the pitch-source edit lands, the preview's side effects). A
TypeScript backend picks one column per row; anything not listed must behave the same.

`tests/editor_parity.rs` checks from the sources that both sides call the shared functions, that
the inline copies stay gone, and that every listed difference belongs to a shared command.

## Not shared yet

Other app/plugin duplicates found while doing this, left as they were:

- `bake_midi_pitch_source`: the plugin builds the baked take itself (default name "Pitch Source"
  instead of "`{source}` · Pitch Source", no `source_bpm` / `ticks_per_beat` copy, length at least
  0.1 s).
- VocalShifter pitch paste: the plugin uses `clipboard_paste::plan_paste`; the app writes
  `pitch_edit` itself and checkpoints before checking the parameter applies.
- `set_param_block_edits` / `restore_game_param_blocks`: the storing step and the checkpoint rule
  are written on each side.
- `history_step` / `history_seek`: the app does its own jump plus analysis carry-forward, the
  block-revision bump and view-cache clear; the plugin uses `editor::history::jump`.

Unifying these changes behavior on one side, so they need a decision first.
