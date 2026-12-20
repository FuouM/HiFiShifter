# midi_service.rs

Source: `backend/hifishifter-plugin/src/host/midi_service.rs`

The **target table** of the host MIDI command surface.

"Two adapters" does not mean two types but two sources of "whom does this MIDI belong to":

- ARA: `DocumentSession` tells us which items this instance claimed;
- Capture (plain VST3 / CLAP insert): there is no document, only the `NativeHost` UI inventory.

## Why this layer exists

Each command used to answer three questions on its own: "who is this clip", "may it be written" and
"must it be read back after writing". Three answers were written three times, so the same take was
readable in `get_midi_take` yet "did not exist" in `edit_midi_take`; the user saw "opens fine, one
edit says not found". With "who is this clip" folded into one service the command layer only says
"what it wants", and "how to write" has exactly one path: the `HostClipTarget` returned by
[`HostMidiTarget::target`], whose `read_midi_take` / `write_midi_take` / `create_midi_item` are the
**only** read/write port of host MIDI (authorization and host-thread discipline live in that layer).

## Iron rules (each corresponds to plan section 1.1)

1. The command layer no longer calls `strip_prefix` itself; conversion goes through
   [`super::midi_target_registry`].
2. `read` has three states: `Ok(Some)` read (**an empty take is also `Some`**), `Ok(None)` not MIDI,
   `Err` the host says it is MIDI but cannot read it. Squashing an empty take into `None` would turn
   "clear the notes" into "this take does not exist", and the user could never draw a second note.
3. A write must be **read back**, and the read-back result is the snapshot handed to the command
   layer: a second read would mix "what I wrote" and "what the host has now" into two truths.
4. Every host call keeps going through the checked authorization (`authorized`) and host-thread
   discipline; this layer starts no thread of its own and does not judge "may it be written", it
   only passes the host's word upward.

## `HostMidiService`

Holds one target table ([`HostMidiWorkspace`]); how the table is obtained is decided by the caller
by shape (see `EditorSession::refresh_host_midi_workspace`). Refresh stays in the session layer
because it needs the owner (authorization closure, closed state), while the service only answers
"what is in the table". `refresh` reads only `NativeHost::ui_scope` and **does not require a
document**: plain inserts have no `DocumentSession`, and this is the only enumeration entry usable in
the non-ARA shape.

## `HostMidiService::with_workspace`

A closure and not a returned reference: the lock must stay inside the service. Handing out a `&`
hands "how long the lock lives" to the caller, and one call site writes the timeline; if that path
takes the same lock again it self-deadlocks (this repository stepped on it twice).

## Test

"The host has no MIDI interface" and "the host says it cannot read this" are two situations: the
former quietly yields an empty inventory (the UI shows "no MIDI here"), the latter must be an error.
