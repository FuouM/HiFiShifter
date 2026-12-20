# midi_import.rs

Source: `backend/hifishifter-kernel/src/midi_import.rs`

Standard MIDI file parsing (`.mid` / `.midi`) with the `midly` crate. It extracts track
information and note events for import into `pitch_edit`.

## Pitch-bend handling

Per the MIDI 1.0 specification:

- Pitch Bend Change (EnH) has 14-bit resolution: center 8192 (00H 40H), range 0-16383.
- Pitch Bend Sensitivity is RPN 00 00, default +/-2 semitones, adjustable through
  CC 101/100 followed by CC 6/38.
- The bend offset is baked into the note pitch at parse time: a bend event immediately
  splits every currently sounding note, so each note segment carries the correctly bent
  pitch and no extra parameter storage is needed.

## Why BPM is clamped to 10..960

In `build_tempo_map_points_from_midi`, `us_per_beat > 0 && is_finite` does not stop
malformed values such as `1e-300`: the computed bpm is about 6e303, and on export
`60_000_000 / bpm` becomes 0, writing a tempo event of 0 us/beat (a divide-by-zero or
freeze in a DAW). The supported BPM range matches the export side's
`fallback_bpm.clamp(10, 960)`, so the value is bounded right at the entry.

## `MidiFileSummary`

- It is a summary, not the whole note list: the drag-and-drop ghost needs only a width.
  Sending all of `track_notes` to the frontend would be hundreds of KB of JSON per drag,
  while the ghost redraws dozens of times per second as the pointer moves.
- `duration_sec` is `end - start` because import defaults to `close_leading_gap = true`
  (see `import_midi_as_clip`): the clip length is the content span, not the time of the
  last file event. Drawing the latter would make the clip look shorter after dropping.

## `midi_file_summary`

The cache key includes the file's mtime and size. During a drag the same file is queried
dozens of times and the summary does not change, but the user may re-export a file with
the same name between two drags. With mtime and size in the key, a changed file
invalidates naturally: no "clear cache" entry point is needed, so nobody can forget it.

## `midi_file_summary_payload`

The standalone app and the plugin are two IPC channels, while the frontend understands one
shape. Writing a separate `json!({...})` in each would give two copies of field names that
can drift, so the shape lives in the core.
