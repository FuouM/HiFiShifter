# project_map.rs

Source: `backend/hifishifter-capture/src/project_map.rs`

Tape-frame to project-frame mapping: translates "which frame was fed in" into "which frame of
the project".

## Why this layer must exist

The capture path has one "position" number but treats it as two different things at once:

- **Tape running position** (feed domain): the frame count of this feed stream from its first
  block to now, always starting at 0.
- **Project time** (project domain): which second of the project this frame really lands on.

In pinned feed streams (VEGAS preview and Render As) the host **does not report a position**,
so project time can only come from a mapping. Round 4 treated "feed-domain 0" as "project 0"
(the default of `HFS_PINNED_ORIGIN`); round 3 treated "raw of the first block" as the project
start. Both are wrong, because the true origin is neither in the host reading nor in a made-up
0: it is on **the capture clip itself**:

    project_frame(t) = clip_start_frame + (t - clip_source_start_frame)

## Why a segment table

A recording can be cut into several pieces by holes (the host stops, position jumps), and a
re-record gives the same material a second take. Each piece has its own
`(clip_start, clip_source_start)`. A table of "start + length" can express all segments at
once, while a single `origin` can express only one.

## Why readers must be lock-free

The audio thread asks "which project segment is this block in" on every block. Taking a lock
would turn recording into a mutex contention against UI readings; that was the lesson of the
round 4 `FeedTimeline`. A seqlock is used instead: the writer (promote / projection rebuild,
non-audio thread) is rare, and the reader (audio thread) only retries a bounded number of
times and honestly answers "no mapping" on failure.

## `PROJECT_MAP_SLOTS`

A recording segment is 8 s of fixed length, and holes and re-records take one piece each; 16
pieces cover "a few minutes of recording plus several re-records". Beyond that the table is
**truncated, not grown**: extra segments cannot be mapped, the reader gets "no mapping" and
falls back to pass-through, an observable degradation rather than a silent misplacement.

## `AnchorPolicy`

The anchor is the only decision of that round that moves where the sound lands, and the three
possible answers produce **identical-looking** products (all are "some audio appears at the
wrong time"):

- `Auto` (default): a **pinned** feed stream is anchored by content only (see `tape_index.md` and
  `alignment_tracker.md`). Its host reading is not trusted, because in Render As it is the previous
  playhead and can still fall inside the clip window by accident. No unique content match means no
  anchor and pass-through.
- `Playhead`: force the playhead (field comparison: does a render also "follow the playhead").
- `Clip`: force the clip start (round 5 behaviour, to reproduce "preview start reads the clip
  start" with one switch).
- `Content`: accept only the content verdict, in every position domain.

## `AnchorSource`

"Which project segment is this block taken for" is the single judgement of that round, and
the **evidence** for the judgement is a different thing from the judgement itself: same
reading with different evidence would be done wrong by the next change, so the evidence must
be readable in logs.

`Content` is its own source because it answers a different question than the other two: they
ask "does the number the host reported fall inside the window" (position), this one asks
"where in the material is this content" (identity). The position of a number cannot say what
it is.

## `FeedAnchor`

It must be an explicit value. Before, the answer to "where is feed-domain 0 in the project"
was hidden inside the mapping formula (implicit assumption = clip start); nobody could review
it alone, assert it, or see it in any log line. As a value it gains three things: a source, a
log line and tests.

## `ProjectMapCell`

It does not store a single `FeedAnchor` because "which segment is current" depends on the feed
frame number of **this block**, and the tape frame number changes every block. A table is the
only shape that can answer "which segment does any tape frame fall in" in one step.

The `probe` field is a `Mutex` rather than an atomic because it holds an `Arc<TapeProbe>`,
and `Arc` has no safe atomic swap (`AtomicPtr` would require manual reference counting). The
discipline is a **leaf lock**: only one `clone()` inside the lock, all related work outside.
The audio thread takes it only on blocks of a stream that is not decided yet, never after.

## `READ_ATTEMPTS`

Bounded retry instead of spinning: the audio thread is **not allowed** to spin without bound.
A publish by the writer is only a dozen atomic writes, so a collision is very unlikely;
colliding twice or more means the reader is repeatedly interrupted in a very narrow window,
and the most honest answer then is "no mapping" (output falls back to pass-through) instead
of waiting on.

## `ProjectMapCell::anchor`

`hint` is the position the host reported on **this block** (`projectTimeSamples`). In a preview it is
the playhead, in Render As it is left at the **previous** playhead. Both can lie inside the clip's
project window, so the window test cannot tell them apart. `Auto` therefore returns `None` for a
pinned stream and leaves the answer to `alignment_probe`; `Playhead` and `Clip` stay forced.

A reader colliding with the writer, or an empty table, returns `None`; the caller passes through
instead of guessing a position.

## `ProjectMapCell::alignment_probe`

Answers one block: the position anchor (forced policies only on a pinned stream), the complete content
candidates, and for each live candidate the correlation at its predicted position. It decides nothing
about locking; that is `AlignmentTracker`.

`position_anchor_suppressed` says that the old rule would have taken `hint` as the playhead. Without
it, "why is there no anchor" could not be answered from a log.

Forced policies (`HFS_CAPTURE_ANCHOR=playhead|clip`) and the off switch (`HFS_CAPTURE_ALIGN=off`) must
not be bypassed by the content check, otherwise the one-key comparison would no longer hold.

## `ProjectMapCell::read_segments`

Probing takes hundreds of microseconds. Inside the read region it would make the writer
(projection rebuild) cost us a retry and a recomputation on every collision. The table has
only 16 segments, so copy it out first and compute afterwards; the cost is 16 `i64` values.

## `AnchorOutcome`

The position anchor and the content evidence are returned together: the caller logs which project
segment the block is taken for, and on what evidence.

## `positional_anchor`

The position rules for the forced policies, and for streams whose host position is reliable.

The earliest segment in the project is the "render starts at the clip start" case. With
several takes it is the only deterministic fallback (table order is write order, not project
order).

## `anchor_at`

`feed_end` answers "how far can this stream still go", so it must be the **remaining length of
this segment**: `segment.project_end() - offset`. Using the whole segment length would keep
the stream "mapped" after it leaves the segment, and the output would keep processing content
after the clip as part of the clip, much worse than pass-through.
