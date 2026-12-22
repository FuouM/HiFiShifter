# trace.rs

Source: `backend/hifishifter-plugin/src/render/extension/trace.rs`

Per-block diagnostic ring: lock-free (seqlock) snapshots of the most recent blocks, written
by the audio thread and read by the actor / diagnostics.

## `BlockTraceRecord::tempo_bits`

Why tempo is recorded: when `[capture] ctx` printed only `music=`, a reader could not tell
why the Music branch did not take effect; that branch requires `music` and `tempo` to be
valid **at the same time**. In a field log `music=841.5(valid)` stayed unchanged for several
blocks while `counted=1`; only by printing tempo as well can "the host gave no tempo" be
told apart from "music is frozen".

## `BlockTraceRing::last_context_line`

Only tests use it. The production path needs to know whether the **shape** of the line
changed, which requires the second return value of `last_context`; taking the whole line
would make every block count as "changed" because the line contains the position.

## `BlockTraceRing::last_context`

Why a shape key: `[capture] ctx` used to be deduplicated by the whole line, and the line
contains `pos`; while the position moves, every block's line differs, so it printed one
line per block (in a field log, 10162 of 26617 lines were this one). The line is meant to
answer "what **shape** is the host giving right now" (pinned? has continuous? music
frozen?); the position itself is covered by the `[capture] clock` summary. With shape
deduplication, one playback prints only a few lines, when the shape really changes.

### `src=`

`src=` answers "was this number used". The same question was asked repeatedly in the
field: `music=16677.1` (about 2.3 hours at 120 BPM) is clearly not a position, so could it
mislead us? The answer is in this column: `src` is the position source the block
**actually adopted**. If the host gives an absurd music value and we used `project`, the
reading goes from "suspicious" to "ignored".
