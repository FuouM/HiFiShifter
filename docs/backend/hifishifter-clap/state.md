# state.rs

Source: `backend/hifishifter-clap/src/state.rs`

CLAP state: the host's opaque byte block to and from the shared component archive (`ComponentState`).

## Why the shell no longer stores bytes itself

VST3's `getState` / `setState` and CLAP's `clap.state` are the same job: encode this instance's edits
into a byte block the host can keep, and read it back. The CLAP side used to **cache the bytes the host
produced and write them back verbatim**: nothing encoded the current edits at save time and nothing
merged edits into the session at load time, so the CLAP archive was a pass-through with no content
(edits were all lost after reopening the project while the log looked normal). Both formats now go
through `ExtensionOwner::encode_state` / `restore_state`: the archive format (edits + capture
inventory + capture curves) and the rules for "when to merge" exist once, so an instance copied
across formats is still readable.

## Why stream reads and writes must loop

`clap/stream.h` states that the host may limit the bytes of one read/write and hints "You need to use
a loop to ensure that you read or write the entirety of your state". A single `write` that writes only
part and returns true is the opposite of a **failed save**; exiting at once on a short read cuts the
tail off, so after reload the edits are missing a piece. Both only show up as "save failed" in the host
log with no other clue, so short reads and short writes are treated as normal progress here.

## `MAX_STATE_BYTES`

The hard upper limit of the component state; consistent with the 64 MiB convention of
`ComponentState`.

Why a limit is needed: if the host keeps returning the same positive number and never EOF, the loop
would never end, and an audio plugin must not hang the host thread. Beyond the limit an explicit error
is returned instead of silent truncation.

## `state_save`

Why saving must encode on the spot: the host saves "the instance at this moment". Replaying the bytes
loaded last time would store a stale payload, and every curve the user drew in this session would miss
the project. The encoding includes the capture inventory and capture curves (the same implementation
as VST3's `getState`).

## `state_load`

A failure does not block loading, with the same discipline as VST3's `setState`: an unreadable old
archive should only lose that edit and not fail the whole project load. The real cause goes to the log
and the restore reading.

Why it must be recorded in the restore reading: the same discipline as VST3's
`IComponent::setState`. "Lose" must be **visible**: the UI reports `restore_unresolved` from it and
the diagnostic bundle can read the cause; a single log line alone leaves the user facing "the
parameters are gone and the log has not one error".

## Tests (`state/tests.rs`)

The end-to-end case (real `clap_plugin_t` -> `state_save` -> short-write stream -> `state_load`) pins
the fact that the archive goes through the shared codec: the old code cached the bytes the host
produced, so an instance that **never loaded** saved an empty container. Saving must now encode on the
spot, the output must be readable by `ComponentState::decode`, and it must be byte-stable after another
load -> save round (the host saves the same project repeatedly).
