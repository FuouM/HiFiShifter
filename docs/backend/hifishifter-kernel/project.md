# project.rs

Source: `backend/hifishifter-kernel/src/project.rs`

Project file model, serialization and the load migrations.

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
