# clips.rs

Source: `backend/hifishifter-kernel/src/state/clips.rs`

The `TimelineState` clip command layer: add, move, delete, state patching, bulk create/copy,
split (with transition options), glue, grouping, silence cut, import/replace and pitch-reference
conversion.

## Why a separate module

`state/model.rs` once held the type definitions and every `impl TimelineState` method in a single
13k-line file, so any one-line change was reviewed inside ten thousand lines of context. The
clip-domain methods live in their own `impl` blocks (Rust allows one type to be implemented across
files); the types live in `state::model`.

## Module layout

`clips.rs` only declares the submodules; each holds one `impl TimelineState` block:

- `clips/add.rs`: `add_clip`, `select_clip`, `import_audio_item`, `replace_clip_sources`.
- `clips/move_ops.rs`: `ripple_shift_clips`, `close_track_gaps_moves`, `remove_clips`, `move_clips`.
- `clips/silence.rs`: `apply_silence_removal`.
- `clips/patch.rs`: `set_clip_state`, `patch_clip_state`, `patch_clips_state`,
  `normalize_clip_source_windows`, channel-decision commands.
- `clips/bulk.rs`: `create_clips_bulk`, `duplicate_clips_bulk`.
- `clips/split.rs`: split, split with transition, `split_clips_at*`.
- `clips/glue.rs`: `glue_clips` and the pitch-clip glue.
- `clips/group.rs`: group, ungroup, toggle group disabled.
- `clips/pitch_reference.rs`: pitch-reference conversion and MIDI note remapping.

## Layering: no upward calls

The commands here are pure data mutation; render, analysis and process config stay with the
caller:

- **Settings** reach the commands as a [`ClipPolicy`] argument (`add_clip`, `create_clips_bulk`,
  `import_audio_item`, `create_midi_clip`, `bake_midi_pitch_source` read `loop_new_clips`;
  `patch_clip_state`, `patch_clips_state`, `set_clip_state` read `sync_edits_across_takes`).
  Production callers pass `config::clip_policy()`; `ClipPolicy::default()` (both on) is the
  process default and is what tests use.
- **Glue**: `glue_bake_plan` says what to render; `editor::glue::bake_glue` renders the temp WAV
  and reads its info; `glue_clips(ids, baked)` applies the descriptor (`None` = no bake or a
  failed bake, the glued clip then keeps the first clip's source). `editor::glue::glue_clips`
  chains the three.
- **Pitch reference**: `convert_clips_to_pitch_reference(ids, curves)` receives the analysed
  curve per clip; `editor::pitch_reference::convert_clips_to_pitch_reference` computes them for
  `pitch_reference_conversion_candidates`. `update_pitch_reference_from_track_params` never
  analysed audio and is unchanged.

## `TimelineState::clear_untrusted_channel_seals`

This used to do the opposite: when `project_file_version >= 5` it stamped **every** take without a
record as "user decided". That rule had two fatal problems:

1. **Every project this program writes is v5** (`CURRENT_PROJECT_FILE_VERSION`), so the rule fired
   on every saved project and sealed all takes as "user decided" at once. That disabled the
   collapse feature, both the background scan and the context-menu "scan fake stereo and convert",
   for all projects.
2. It recorded "this was the user's decision" instead of "what the user chose". That can be
   neither verified nor explained afterwards: it fabricates intent.

Now it only **cleans up**: a record with `ORIGIN_USER` but no `chosen_mode` was forged by that rule
and is always cleared back to `None` (undecided), handing the take back to the scan. Real user
choices are written by `ChannelDecisionRecord::user`, carry `chosen_mode`, and are not affected.

## `TimelineState::patch_clip_state`

Source-window sync for "sync edit all takes": `source_start/end` in the patch is the active take's
**absolute** window. Writing the same number into the other takes would erase each take's own
material position and window length: dragging a clip start or length would make the inactive
waveforms jump to the active window first and then be pulled back by the backend snapshot. Only the
active take's "old -> new" shift is taken, scaled by each take's own rate, and applied to that
take's own window.

The collapsed-window repair must run before `sync_take_from_flat` (that step writes the clip
projection back to the takes, so with the wrong order the take's collapsed value is written back to
the clip and the repair is wasted). It runs on every patch because it is one float comparison and
there is no single entry through which a collapsed window gets written (`set_clip_state`,
`set_clips_state_bulk`, paste, split and host sync all pass here). Only the one common exit spares
every call site from remembering to validate.

## `TimelineState::normalize_clip_source_windows`

Runs once when an old project is opened. The crash left zero-width windows such as
`[99.211, 99.211)`, already written to disk; guards on the frontend Slip and the write path cannot
repair projects that are already saved. Only clips are fixed, not takes: the clip window is the
take's projection (see `ClipTake::apply_to_clip`), so after fixing the clip a single
`sync_clip_takes_from_flat` projects it to the takes. Fixing both sides in the migration would
create two out-of-sync values.

## `TimelineState::can_split_at`

Splitting is the premise of the command layer's "decide first, then checkpoint" order:
`checkpoint_timeline` always produces one undo step, while "split on a clip edge" changes no byte.
Ten presses would leave ten empty steps in the history, and undo would take ten presses to get back
to the real previous step. With the criterion extracted, the command layer rejects such requests
before the checkpoint (see `commands/timeline.rs::split_clip`).

The edge tolerance must equal the one in `split_clip` exactly: `1e-6` seconds, the same constant as
`SPLIT_EDGE_EPSILON_SEC` in the frontend `splitTargets.ts`. If any of the three drifts, the frontend
says "can split" while the backend says "cannot", or the reverse. So this criterion may have only
this one backend implementation, and the frontend must not derive it again.
