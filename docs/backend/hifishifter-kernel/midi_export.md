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
