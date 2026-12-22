# midi.rs

Source: `backend/hifishifter-plugin/src/host/reaper/midi.rs`

Native REAPER MIDI item/take read and write. ARA 2.0 has no MIDI object, so MIDI can only go
through the host's native API. The module gathers the stable `MIDI_*` /
`CreateNewMIDIItemInProj` functions of the official `reaper_plugin_functions.h` and calls them under
the same authorization/thread discipline as the existing take enumeration.

## `MidiTakeSnapshot`: two hashes, two uses

This is the most important contract of the module.

| Field | Produced by | Use | Crosses the serialization boundary |
|---|---|---|---|
| `host_token` | host `MIDI_GetHash` (may be missing) | change token: did the host side change | yes (compare only) |
| `data.content_hash` | `MidiTakeData::refresh_hash()` (blake3) | CAS token: is this the copy I saw | no (`skip_serializing`) |

They must be two names because they once shared the single field `content_hash`, so `edit_midi_take`
compared the **host token** with the frontend's **canonical hash**. They never match, so every edit
reported `midi_take_conflict`: not an occasional conflict but a deterministic failure.

`host_token` may be absent because it only answers "did the content change". Absence disables only
that fast path; it does not mean "no content", which `data` answers.

## Read path value (`NotesOnly` etc.)

It is a value and not a log line because it decides two user-visible things:

1. **Whether controller lanes are writable.** `NotesOnly` means CC / PB / SysEx / Meta were all not
   read, so any whole-table write-back would delete the user's content on those lanes.
2. **What the capability bits are.** `expression_round_trip` used to be a function returning a
   constant, so "can it be written back losslessly" had nothing to do with "how it was actually
   read", a lie to the frontend.

## `build_midi_snapshot`

It is the single implementation of the "two hash spaces" contract, and so can be unit-tested
without the host API; `read_midi_take` is left with "call the API, assemble arguments".

## Write order: 0 bytes first

Writing 0 bytes for empty content gives a truly empty table. The old code appended a CC123
unconditionally to "keep the MIDI identity", so every take gained a controller event the user never
wrote. Now the 12-byte fallback is written only when the host really loses the MIDI identity, and
the fallback itself is read back and checked.

## `encode_events`

`map` is the single place for time conversion; the function only makes the host call "project
seconds -> take tick" and never multiplies or divides by any constant (see `midi_time`).

## `read_midi_take`

Three results must not be squashed into two. The old code folded them into `Option::None`, and
`workspace` interpreted `None` as "keep the previous round's content", so "unreadable" and "read
empty" became the same product outcome: the user deletes all notes in the host and the plugin
canvas stays at the pre-delete state. Empty is a value, not a failure.

## `EventTableRead`

Two branches rather than `Result<Vec<u8>, String>`: "the host gave bytes" and "the host rejected
this read" are different things. The former may be 0 bytes (a truly empty table), the latter needs
the fallback. A single `Err` would treat an empty take as a fault, exactly the user report "clearing
all notes errors".

## `ensure_the_empty_table_is_trustworthy`

Without this check "read empty" and "read broken" cannot be told apart upstream: a silent read
failure is projected as an empty canvas and the next write-back **permanently deletes** the notes
the user cannot see. With it the contradiction is rejected, the manifest gate keeps the previous
round's content and marks degradation: the user sees "cannot be read" instead of "it is gone".

## Verdict without an event table

REAPER returns false from `MIDI_CountEvts` on an empty take. Treating "count also unreadable" as a
fault would make a take impossible to empty, which was the reported bug.

## `read_all_events`: why there is no NULL query

`MIDI_GetAllEvts(take, NULL, &size)` returns false **by design**: it is the "how big do I need"
query mode (`if (!buf) { *bufsz = sz; return false; }`). The old code treated that as a failure,
so the plugin **never** read MIDI through the event table; every read took the `MIDI_GetNote`
fallback. Real-host logs (REAPER 7.85, plan 0.2) gave two mutually exclusive answers at the same
moment:

| Who | Call | Result |
|---|---|---|
| ReaScript | real buffer | `true`, 36 bytes |
| plugin | `NULL` query | `false` => logged "event table unavailable" |

Consequences: the controller surface was always empty (CC / PB / SysEx / Meta unreadable),
`expression_round_trip` being always `Full` was a lie to the frontend, and an empty take failed even
the fallback (`MIDI_CountEvts` also returns false for an empty take), so clearing all notes
necessarily reported "host MIDI event table read failed".

Hence only one path: **provide a buffer**. When the capacity is insufficient the host writes the
required byte count to `*bufsz`; grow to it and retry (cap `MAX_EVENT_TABLE_BYTES`).

## `strip_host_all_notes_off`

The read path must do this because the host represents "no events" as a table of exactly 12 bytes:
a `B0 7B 00` at tick 0 (or after the last event). It is the host's reset marker, not a controller
the user drew. Projected as is into `ControlChange { controller: 123 }`:

- an empty take would no longer be empty: after clearing all notes the canvas keeps a point nobody
  drew;
- every read-back has one more event than was written, so content hashes never match;
- the user edits CC123 as an ordinary controller and the undo stack gains a step written by the
  host itself.

Only the last one is dropped because the user may have drawn CC123 in the middle (real content, to
keep), while the host-appended one is always at the end after sorting. Dropping just one also avoids
treating several reset markers in corrupt data as user content.
