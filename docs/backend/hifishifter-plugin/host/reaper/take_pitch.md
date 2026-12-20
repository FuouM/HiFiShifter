# take_pitch.rs

Source: `backend/hifishifter-plugin/src/host/reaper/take_pitch.rs`

Reads and writes a take's pitch envelope (REAPER `PITCHENV`) inside the item state chunk.

## Why the chunk and not the `Envelope*` API

1. **Creation**: `GetTakeEnvelopeByName` returns null while the take has no pitch envelope, and
   "create a pitch envelope" has no entry point of its own; only writing the state chunk works. The
   stand-alone app's `.rpp` export has long done this
   (`import::reaper_export::build_take_pitch_envelope`), so the format is already pinned by
   round-trip tests.
2. **Consistency**: the reverse write-back already established the rule "change only the target
   block, keep everything else byte for byte", and both structural write-backs share one parser.
3. **Less risk**: the signatures of `InsertEnvelopePoint` / `DeleteEnvelopePointRange` /
   `Envelope_SortPoints` must be verified version by version, while a chunk is plain text.

## Scope: the one take located by take GUID

Both structural write-backs share the parser of `super::take_chunk`: single-take and multi-take
items are one scheme (multi-take only adds a `TAKE` marker line before each take). This module
used to accept only the single-take shape with take fields directly under ITEM and rejected every
multi-take item, yet take FX most often sits on one take of a multi-take item. The criterion is
now "the take whose GUID equals"; no unique match is still a rejection (no guessing).

## Coordinate domain: playback time, without source start

`EnvelopePoint::time` is the first field of `PT` in the chunk and belongs to the take's playback
time axis (u = 0 at the in point, scaled by `PLAYRATE`). `SOFFS`, SECTION `STARTPOS` and the
reverse flag do not enter it (confirmed by real-host rendering). So this module neither reads nor
writes `SOFFS`: a whole-block replacement keeps the other fields byte for byte, and must not add the
source start on the side.

## `read_take_pitch`

"No pitch envelope" is the normal case (most takes have none) and counts as success; the caller
treats the host value as 0 instead of reporting an error.

## `rewrite_take_pitch`

Whole-block replacement rather than point-wise insert/delete: reading and writing the envelope must
come from the same data (this path is a one-shot snapshot, not a live binding). Point-wise changes
must handle leftover old points, and leftovers make the converted curve have extra segments; the
user hears "pitch is wrong after conversion" without seeing the extra point.

## `read_block`

Kept apart from `read_take_pitch`: that one first finds this take's field area in the item chunk by
GUID, while an envelope object already gives a `<PITCHENV>` block and has no take context to find.
Both only "read `PT` lines as points": same invariants, different input.

## `block_text`

Why an empty point set still returns a header-only block: measured on a real host, handing the
host a `<PITCHENV>` with only `ACT/VIS/...` makes it delete the whole envelope, which is exactly
the semantics of "clear a curve". The item chunk path is the opposite (the host drops an empty
block there, so deletion is expressed there by not writing the block at all).
