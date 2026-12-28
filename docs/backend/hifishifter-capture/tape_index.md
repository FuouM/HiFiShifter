# tape_index.rs

Source: `backend/hifishifter-capture/src/tape_index.rs`

Answers "where in the captured tape does this block occur?" from the samples themselves. It replaces
the scored envelope search of the former `anchor_probe.rs`.

## Why an exhaustive index and no score

What recording captured and what preview / Render As feed in is **the same dry signal**, so the
position of a block is a lookup, not a similarity question. A top-k search with a score threshold
always has some answer, and on repetitive material (a loop, a copied phrase) the best score picks one
of several equally right places. That anchor is self-consistent but wrong. The index returns
**every** place where a window occurs, so "several places" stays visible as ambiguity.

## How a block becomes candidates

- The index is a suffix array over the mono mix of the tape. Windows that touch a hole in the
  coverage are left out.
- A block is cut into windows of `TAPE_WINDOW` samples every `TAPE_WINDOW_STEP` samples. Windows below
  `WINDOW_MIN_RMS` are skipped: silence occurs everywhere and proves nothing.
- Every occurrence votes for one `project_zero` (the project frame of feed frame 0) and one take.
- Each candidate is then checked over the covered samples of the whole block (`MATCH_MIN_NCC`).

`project_zero` is already a project frame, because the tape origin is one. A "material domain" does
not exist in this module.

## Limits

- `MAX_INDEX_FRAMES`: a longer tape gets no index. The answer is then "no candidate" and the output
  passes the input through; there is no fallback to a scored search.
- `MAX_BLOCK_CANDIDATES`: beyond it the set is marked as overflowed, which counts as ambiguous. It is
  a safety valve, not a top-k selection.

## `TapeProbe`

Samples and index sit in one `Arc` and are published together. In two steps there would be a window
where the index says A and the samples say B.

## Audio-thread discipline

The index is built on a non-audio thread. A query uses fixed stack arrays: no allocation, no lock, no
log.

## `alignment_enabled`

`HFS_CAPTURE_ALIGN=off` (or the older `HFS_CAPTURE_PROBE=off`) turns the lookup off for an A/B
comparison. `Auto` then has no anchor on a pinned stream.
