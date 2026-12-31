# midi_export.rs

Source: `backend/hifishifter-kernel/src/midi_export.rs`

Exports edited pitch curves (and MIDI takes) as MIDI files (SMF).

## Why it lives in the kernel

The whole chain is a pure transformation: read the pitch data in the timeline, write a file. It
touches no host API and no Tauri, so the standalone app and the ARA plugin can share one
implementation; "export the edited pitch as MIDI" in the plugin therefore needs no host write
interface.

## Why the entry takes a timeline instead of AppState

An earlier signature required `&AppState` only to `lock()` once inside and clone. Taking
`&TimelineState` lets the caller decide how to obtain the snapshot and decouples this module
completely from application state (the plugin's snapshot comes from its own session).

## Tempo Map integration

Seconds → ticks goes through [`tempo_integration`](tempo_integration.md) for both the project
export and the MIDI Take export (re-exported here as `TempoTickConverter`).

## `export_midi_take_to_file`

It exports the take's content as is: notes are still written from `data.notes`, not flattened
and not quantized; expression events are written by time; tempo / time signature / key
signature go into the conductor track. This differs from the pitch-curve export, which
flattens to a single line.

## `build_midi_take_bytes`

Why it exists: "copy MIDI to the system clipboard" wants exactly this byte string, and it must
be byte-identical to "export MIDI file". Two encoders written separately would sooner or later
give "the exported one round-trips, the copied one does not". Only the disk write is replaced by
a `Vec<u8>`.

## Pitch-curve export: segmentation

`segmentation_mode` is `auto` (default, also for clients that omit it) or `legacy`. `auto` takes
note boundaries from GAME where audio covers the curve, see
[`pitch_midi_export`](pitch_midi_export.md); `legacy` only scans the curve. Either way the
candidates go through `midi_export/candidates.rs`, and pitch always comes from the edited curve.

- **Base semitone**: the semitone most frames round to, not `(min + max) / 2`. One frame that
  drops an octave used to detune the whole note.
- **`export_slides_as_pitch_bend`** (default off): off writes notes only, with no PitchBend and no
  Pitch Bend Sensitivity RPN. On keeps a glide in one note and writes the curve as bend. The range
  is the 95th percentile of the deviation, 2 to 24 semitones; a maximum would let one glitched
  frame push it to 24.
- **Curve origin**: a track curve starts at a frame, which can be before `start_sec`. Notes are
  placed from the frame's time.

## `move_export_region_to_start`

Tempo Map points are anchored in seconds and MIDI counts ticks, so moving only the notes would
misplace them against the tempo changes. `midi_export/region.rs` builds a map for the region: the
tempo, meter and scale in effect at its start become the state at 0, the points inside it move, the
rest is left out. The region is the union of all exported entries. Only the export's own clone of
the timeline changes.
