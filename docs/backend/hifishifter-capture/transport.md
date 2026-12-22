# transport.rs

Source: `backend/hifishifter-capture/src/transport.rs`

Transport session (`TransportSession`): the explicit lifecycle of one "play", from start to stop.

The old code inferred "is it playing" from four independent signals: `kPlaying`, whether the
position moved, whether the input content changed, and the prefetch play bit. When the host keeps
sending blocks after stopping, all four can show "running" at once. This module collapses them
into one state machine: only `Starting` (a bounded start window) or `Rolling` lets time advance;
`Paused` and `Stopped` always freeze.

Responsibility is narrowed: it answers only "is this the same play, and when to freeze". The
coordinate domain is answered by `HostClock`, offline/frozen preview by `ProcessingPass`. The
order is fixed: `ProcessingPass` -> `HostClock` -> `TransportSession`.

## Why `Starting` -> `Rolling` does not increment the epoch

The VEGAS Event FX domain switch happens exactly on the rising edge of `kPlaying`: a pre-roll
block in the absolute domain opens the `Starting` window, and the next block sets `kPlaying` and
switches to the relative domain. If the rising edge were treated as a new session, the domain
switch would never get a chance to run; the 0.68 s of absolute-domain head seen in the field was
left exactly this way.

## `FeedKind`

Which kind of timeline the host feeds us.

"The host did not report transport" has two very different causes:

- Warm-up before start: it really has not started; the window closes and the position must
  freeze.
- A pinned timeline: the host is rendering/bouncing offline; it reports neither `kPlaying` nor a
  moving position but keeps feeding different audio block by block. That is not warm-up but a
  timeline, and it must advance until the host changes its tune.

Treating the latter as the former reopens the window every second, each reopening with a new
epoch, and a new epoch re-anchors the position to `raw_start` (= 0): the 31 "restart every
1.024 s" events seen in the field.

## `NO_RAW`

Sentinel for "first raw reading unknown". Why not 0: project 0 is a legal start; using 0 as the
sentinel would read "first block at project 0" as "unknown".

## `CaptureMapMode` (env `HFS_CAPTURE_MAP`)

Source of the project position. Why it is a switchable criterion: "which project frame does frame
N of the feed domain correspond to" is the one decision of that round that changes where sound
lands. It had three historical answers and their artifacts are identical ("some audio appears at
the wrong time"):

- `clip` (default): decided by the position of the capture clip in the project, the only
  answer with evidence;
- `origin` (round 4): feed-domain 0 is project 0;
- `raw` (round 3): feed-domain 0 is the first block's `projectTimeSamples`.

With a switch the three mappings can be compared in the field with one setting, without a new
build; the same discipline as `HFS_PINNED_FEED`, `HFS_RENDER_RUN` and `HFS_HOST_WAIT_MS`. How to
read it: render the same material three times; only the correct mapping gives zero offset.

### The current mode and `HFS_PINNED_ORIGIN`

Why `HFS_PINNED_ORIGIN` is still read: it is the name of the round-3 switch. Field scripts and
debugging notes mention it, and deleting it would turn "reproduce from the old notes" into a
silent no-op. It is read as an alias of `HFS_CAPTURE_MAP=raw`, with a deprecation log line.

## `CaptureAnchorMode` (env `HFS_CAPTURE_ANCHOR`)

Anchor policy. Why separate from `HFS_CAPTURE_MAP`: `MAP` answers "which table", `ANCHOR`
answers "where is the table's zero". They are orthogonal and their errors look the same in the
output; separating them allows one-switch localization.

## `TapeCursor`

The own position of one feed stream. One domain only.

Why separate from the project position: the same `i64` used to be both "frame N of the feed" and
"project frame N", so "is the pinned stream's 0 project 0" could only be answered by an
environment variable (see `CaptureMapMode`). The answer is that it is neither: feed-domain 0 is
the first frame of this stream, and its project position is given by `project_map::FeedAnchor`.

Why no origin is stored here: the next reader would take it for the project start, which was the
error of the previous round. The type only answers "how many frames has this stream fed so far",
a pure count.

### `TapeCursor::default`

Why handwritten instead of derived: `derive(Default)` gives `first_raw` a 0, and 0 is a legal
host reading (project 0). Using 0 as "unknown" would make `note_first_raw` never record the first
block, and the diagnostic value would silently become false.

## `TransportState::tape`

The feed stream's own position (see `TapeCursor`). Why it must survive across blocks: the struct
is rebuilt for every block (see the construction in `playback.rs`), so like `feed`,
`window_spent` and `pinned_signal_frames` it is persisted in the stream geometry, read at
construction and written back after `observe`.

## `FEED_PROMOTE_SEC`

How long a pinned feed must run before it is recognized, in seconds.

Why 0.5: long enough to exclude "the first pre-roll block" (usually a single block), far shorter
than any real render. Relative to the start window (1 second) it is half the window: recognition
must happen before the window is spent, otherwise the position has already frozen for a while
and advancing again leaves a hole.

## Pinned-feed behaviour switch (`HFS_PINNED_FEED=0` disables)

Why a switch: this criterion changes who decides the position. When on, we no longer pull the
position back to the anchor and the output follows the order in which the host feeds blocks. The
criterion has three conditions (pinned + signal + not armed), but the misjudgement "some host's
block sequence happens to look pinned" cannot be enumerated offline. A switch lets the field fall
back to the old behaviour at once without a new build; the same discipline as `HFS_RENDER_RUN`.

Why `OnceLock` instead of reading the environment every time: it is called on the audio thread;
`getenv` happens only once per process and afterwards it is one atomic read.

## `TransportFacts::had_blocks`

Whether this stream already had blocks before this block (the opposite of `!had`).

Why it is passed explicitly: "first block" is the only usable evidence of the feed start. On the
first block `pinned` is naturally false (nothing to compare with), and missing it would make the
whole timeline start one block late.

## `TransportVerdict::pinned_candidate`

This block belongs to a "pinned candidate" but has not reached the 0.5 s promotion.

Why candidates also count into the feed domain: candidate blocks already advance the position by
block length (start window). If only blocks after promotion went through `TapeCursor`, the first
0.5 s would stay in the raw domain and leave a hole at the seam.

## `TransportVerdict::fed_before`

Frames fed before this block (feed domain, including blocks inside the start window).

Why no origin is attached: the project position is not here; `project_map::ProjectMapCell`
computes it from the tape frame number. An origin here would be taken for the project start by
the next reader, which was the error of the previous round.

## `TransportConfig::promote_frames`

Frames with signal needed to promote to a "pinned feed". Why half the window: see
`FEED_PROMOTE_SEC`; recognition must finish before the window is spent.

## `TransportState::note_transport` (rule 1)

Rule 1: a real transport event. The host reports play/offline, or starts reporting a new
position. It restores both the start window and the promotion count, because the "pinned
timeline" ends at that moment.

Why the timeline is zeroed too: rule 1 means "the pinned stream ends here". Keeping `frames`
would make the next pinned stream continue counting from the end of the previous one, and a
single render would gain tens of seconds of offset out of nowhere.

## `TransportState::observe`

`fed_before` must be read before any branch, because `note_transport` clears it on a transport
event.

Rules (the numbering is the order of the checks in the code):

- Rule 1, transport first: the host reports play, offline, or starts reporting a new position;
  it is walking its own timeline and the pinned feed ends here.
- Rule 2, a pinned feed runs until the host changes its tune: no new epoch, no reopened window,
  no anchor change; the caller keeps counting by block length. This is the whole secret of "one
  render is one pass": re-anchoring can only be triggered by a new epoch, and this branch
  produces none.
- Rule 3, window to pinned feed: the three criteria are `pinned` (the host is not reporting a
  position), `signal` (it really feeds different audio, which excludes the FL Studio style of
  "after stop, keep sending the same buffer") and `!armed` (the user is not recording; recording
  time can only come from the host, the plugin never invents it). Only when all three hold is
  "this is a pinned timeline" accepted. The first block also counts as the first frame of the
  feed: `pinned` is naturally false on it (no previous block), but "host not playing + content in
  the block + not recording" already shows the start of a feed stream; with a real play,
  `kPlaying` arrives at the same time and `start_window_open` does not hold. Missing this block
  would start the timeline after block 1 and the position would jump back to 0 at promotion.
- Rule 4, the window is single-use: once used, only rule 1 can restore it.
- Stop wins over the window: `kPlaying` falling from 1 to 0 freezes at once. Never reinterpret
  it from content change or silence, and never extend the start window (that is not "not started
  yet" but "already stopped").
- Start window: the host cannot set `kPlaying` in time, but the window has a hard upper bound.
- A real new start (from `Idle`/`Paused`/`Stopped` into `Rolling`) is a new epoch; pre-roll and
  the main body are the same performance, so `Starting` -> `Rolling` does not open one.

Feed-domain advance: candidate blocks and pinned blocks both count, because what they feed is
the continuous content of this timeline. Promotion does not change the position: one render has
one start, and promotion only "recognizes it as a timeline". Counting starts at the first block,
so the position is continuous at the moment of promotion (the 0.489 s of the candidate window
used to be counted as one hard jump).

Window spent: reaching the limit means "spent"; it is not reopened until rule 1 restores it.
