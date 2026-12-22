# take_chunk.rs

Source: `backend/hifishifter-plugin/src/host/reaper/take_chunk.rs`

The field area of **one take** inside an item state chunk, located by take GUID. Single-take and
multi-take items share one parser.

## Why this layer exists

REAPER's item state chunk has two shapes:

- **Single take**: the take's fields (`GUID` / `SOFFS` / `<SOURCE>` / `<PITCHENV>` ...) hang directly
  under `<ITEM>` (depth 1);
- **Multi take**: a bare `TAKE` marker line precedes each take, the rest of the structure is unchanged,
  so at the same depth there are N `GUID`s, N `<SOURCE>`s and N `<PITCHENV>`s.

The two structural write-backs (`take_pitch` and `source_direction`) once implemented only the first
shape and returned "the host item has more than one take" for the second. Take FX is **most often**
attached to one take of a multi-take item, so "convert the pitch line to a take envelope" and "reverse"
simply failed under take FX.

This layer cuts a chunk into "the field area of each take" (`TakeSection`) and guarantees that every
lookup **first identifies the take by GUID** and then finds the block inside its field area. When the
specified take has no unique match it errors and never falls back to "the first": guessing wrong means
corrupting somebody else's audio.

## Four spellings of the take marker

The host writes `TAKE` / `TAKE SEL` / `TAKE NULL` / `TAKE NULL SEL` (in `reaper.exe` these four
literals are the table the host reader compares verbatim). Recognizing only a bare `TAKE` would treat
the marker of the **active** take as an ordinary field: its field area merges into the previous take and
`GUID` resolves to the previous one, which shows up as "this take is not in the item" while the user can
plainly see it.

## A line can close itself

RPPXML allows a leaf block on one line (`<KIND ...>`). Such a line is neither "open" nor "close":
treating it as open leaves the stack one level deep at the end of the file, the whole chunk is judged
"incomplete", and the caller concludes that the host read corrupt data, so an intact item can never be
written.

## Rule: locate only, never rewrite

This module only answers "which lines belong to this take / where is this block". Rewriting remains the
caller's job: it emits every other line unchanged. Separating "parsing" from "rewriting" is what allows
the rule "byte for byte except the target block" to be pinned by unit tests.

## `is_complete_item_state`

`GetItemStateChunk` can write only as much as the caller's buffer allows, so the text read may be just a
prefix. "Can it be parsed as a whole ITEM" is a more reliable criterion than guessing another byte count:
truncation always leaves an unclosed block, while an intact chunk always closes.

It does **not** require a take inside: the criterion serves "was reading finished", not "can an envelope
be written". Clipboard copy goes through it as well, and an empty item (with no usable take identity)
still has a complete state; judging it "unfinished" would only make the copy spin against the 8 MiB
budget and then report the wrong reason.

## `classify`

One shared function for the three scans (sectioning / finding fields / finding blocks), so a question
such as "does a self-closing line count as open" cannot be fixed in one place and forgotten in another.

## `scan`

Content after ITEM is not a complete item chunk. In a multi-take item the span between `<ITEM` and the
first marker holds **item-level** fields (`POSITION` / `LENGTH` / `IGUID` ...), and `TAKE NULL` is an
empty slot. Only field areas that are really a take are kept, judged by content (does it have the take's
own `GUID`) and not by position: that way both host spellings ("the first take with or without a
marker", both exist in real projects) work, and the item-level span cannot pose as "take 0".

## `describe_shape`

A shape and not the full text: a chunk can carry plugin state and file paths (tens of KB to several MB).
Debugging needs only "at which level it broke": the byte count, the non-empty line count, how many levels
remain unclosed at the end of the scan, and the first and last lines. Together they distinguish
"truncated" (`depth_end > 0`), "one extra close" (`depth_min < 0`) and "not an item chunk at all"
(`first` is not `<ITEM`).
