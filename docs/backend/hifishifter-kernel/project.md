# project.rs

Source: `backend/hifishifter-kernel/src/project.rs`

Project file model, serialization and the load migrations.

## Module layout

`project.rs` only declares the submodules and re-exports their public items, so every item
stays at `crate::project::X`.

- `format.rs`: `ProjectFile`, `MediaEntry`, `SynthConfig`, the version constant, version probe,
  `load_project_file` and save serialization (extension decides JSON vs MessagePack).
- `migrate.rs`: the ordered migration step lists and `finalize_timeline_for_session`.
- `paths.rs`: relative source paths on save, path resolution on open, project name.
- `save.rs`: timeline slimming before save (`prepare_timeline_for_project_save`).
- `scale.rs`: `CustomScale` and the default base scale.

## Migration order

Every step is a `fn(&mut TimelineState, version)` listed in `migrate.rs`.

- `LOAD_STEPS` (run by `load_project_file`): normalize takes, v<8 gain split, common param
  curves, dense pitch_edit clear, breath separation (version-gated), restore derived clip
  fields, repair degenerate source windows, sync takes from flat.
- `SESSION_STEPS` (run by `finalize_timeline_for_session` after path resolution): v<4 open-ended
  source end, v<4 loop default, non-loop window normalize, sync, v<8 gain split, normalize takes,
  common param curves, breath separation, track order and tempo map, file metadata, sync, clear
  untrusted channel seals.

Five steps appear in both lists. `finalize_timeline_for_session` is also the only migration
entry for `-UNDO` snapshots, which never pass through `load_project_file`, so the lists stay
separate; the golden test `tests/project_file_golden.rs` pins the combined open result.

## `CURRENT_PROJECT_FILE_VERSION`

The latest project file version read and written by this program. When a file has a higher
version, the user must confirm before loading is attempted.

- v4: Clip Take structure (`takes` + `active_take_id`), `Clip.loop_enabled` (Loop / looping
  source attribute) and `Clip.snap_offset_sec`. v3-and-earlier flat Clips migrate to a single
  Take on open and get Loop filled in from the "enable loop for new audio blocks" setting (see
  `open_project`).
- v5: `ClipTake` gained `channel_mode` (channel mode, 0..=4 aligned with REAPER CHANMODE) and
  `source_channels` (source channel count). Old projects deserialize `channel_mode` as 0
  (normal) and `source_channels` as None, and `finalize_timeline_for_session` normalizes
  out-of-range values: no data movement needed. v5 also introduced the notebook fields
  `notes_markdown` (body) and `notebook_assets` (attachment registry: images and HiFiShifter
  clipboard payloads, bytes embedded as base64 **inside the project file**, so the project is
  self-contained: copying, sharing or packing never loses images). Both carry `serde(default)`
  and default to empty, so old files open as usual.
- v7: param blocks became "Take source-domain edit set + derived view".
- v8 settled two things at once:
  1. Three-layer gain normalization. v7-and-earlier projects have a single gain stored on the
     take; on open it is promoted to the item layer once; from v8 `normalize_takes` no longer
     moves between layers.
  2. Take-level MIDI content (`ClipTake.midi_take`) became authoritative; the old
     `midi_note_data` is demoted to a compatibility mirror with `role=PitchReference`. Loading
     migrates old pitch reference blocks to `MidiTakeData{ role: PitchReference }`, so old
     projects sound and render the same.

Why v7 has no compatibility branch: the development builds were never distributed to end
users. The old absolute-frame blocks, merge intents and split/stretch records were all deleted;
those fields in old projects are ignored by serde and block editing starts from an empty set.
