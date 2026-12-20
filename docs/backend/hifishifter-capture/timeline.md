# timeline.rs

Source: `backend/hifishifter-capture/src/timeline.rs`

Projects captured segments into a `TimelineState`: it resolves overlaps, coalesces adjacent
pieces and builds clips. The audio thread only writes each block at its project position
(`capture.rs`); segments may overlap (host seek-back, loop wrap, re-recording), and merging is a
view concern because the audio thread can neither allocate nor do interval arithmetic.

## Overlap rule: the later recording wins

Segments are sorted by recording order (take number, then segment index inside the take) and
laid out one after another; each new segment cuts away the part of the existing intervals it
covers. The take number grows with every recording, the segment index grows within one
continuous recording. "Lap 2 overwrites lap 1" and "the re-recorded phrase overwrites what it
covers" are the same rule; neither needs a special case.

## Loop regions: compose first, then later wins

Several laps recorded in the same `(loop_start, loop_end)` that overlap each other in project
time are first composed into one PCM in recording order (a later lap overwrites the frames it
actually recorded; frames it did not record keep the earlier lap). The result then takes part
in the overlap rule as one unit. Different regions, or the same region without overlap, stay
separate clips: "recorded something early and something late" must not be merged into one.

## The tape: segments are containers, the tape is the content

A segment is a memory container (fixed 8 seconds, see `capture.rs`), while a recording is one
continuous performance. A clip can reference only one source and one contiguous source window,
so anything that spans segments needs a contiguous source domain: the tape. The segments of one
take are joined end to end in recording order; the in-tape start of segment k is the sum of the
frame counts of all earlier segments. Two user-visible results:

1. Segment boundaries do not exist for the user. A 40 second recording is one clip, not five.
   Segment capacity is a memory policy and must not leak into the timeline (it used to leak
   because merging required "the same segment").
2. A clip identity is `(take, in-tape offset)`: "which part of which recording". It does not
   depend on how many segments the clip spans or where it lands in project time, so
   re-projection does not shift the user's edits.

## Silence is not a hole

Silence stays inside the clip (the source window contains it; the waveform shows a flat part).
It used to be dropped piece by piece, so "I was silent for these two seconds" vanished from the
timeline, later content moved forward and project time no longer matched the material. Now only
a real lack of data (host stopped, position jump) cuts a clip; the timeline then shows an empty
span, which is honest because nothing was recorded there.

A recording that is entirely silent still produces no clip (the "has material" test is "has
audible content", see `MaterialSummary::is_silent`). If an all-silent take counted as material,
the plugin would replace the track with silence, which the user experiences as the plugin
muting the track.

## Units

Segments are in the project sample domain (the domain of `projectTimeSamples`). Seconds =
frames / sample rate, converted separately for segment start, segment length and in-segment
offset. They are deliberately not combined into one expression: that would hide the only
question that matters, which rate was used.

## `CAPTURE_TRACK_ID`

Why one track: Capture records one stream, the mix arriving at this plugin; the host input bus
does not provide per-track material (that would need multiple instances). One track is the
honest shape, and "recorded several times" is expressed as overlap in time (the later wins),
not as parallel tracks.

Why a constant instead of deriving it from the host: the host does not even give us a name
(there is no native extension), and in Capture mode there is only one stream. A made-up name in
logs and project files is worse than an honest fixed one.

## `CAPTURE_EDGE_FADE_SEC`

Outer-edge fade of every projected clip, in seconds. A clip start or end can land in the middle
of a waveform and a hard cut clicks. 2 ms is inaudible but removes the step. Internal segment
boundaries no longer exist after `coalesce`, so the fade only applies to real take boundaries.

## `ProjectionTake::content_fingerprint`

Why the caller supplies it: the content hash is already computed once at `promote`
(`content_hash`); scanning all PCM again during projection would be waste. `None` only occurs
in test fixtures and old paths; `build_tapes` then computes it over the concatenated planes.

## `TapeSegment`

Why `Owned` exists: loop composition produces new PCM whose lifetime belongs to the `Tape` and
cannot pretend to be the input slice's `'a`. `Deref` lets every read site (concatenation,
overlap, silence check) treat both kinds alike.

Why `Box`: `Segment` holds two Vecs, the coverage table and a budget reservation (about 288
bytes). Inlining it would make every `TapeSegment` that large, while most segments are borrowed.

## `Tape`

Why a plain tape keeps segments consumed by composition: `offsets` and the source windows of
existing clips use "absolute in-tape frames" as coordinates. Removing a consumed segment from
`segments` would shift the offsets of all later segments, and the user's selections and edits
would land on different audio. Consumed segments stay in the tape with `active = false` and
just stop producing pieces.

### `Tape::piece_id`

Why a composed tape uses the loop region start: one loop region generates one clip, so adding a
lap does not shift the user's selections. Plain tapes keep using `(take, in-tape offset)`.

Why a suffix when `offset > 0`: later non-loop content can cut a composed tape into two pieces;
naming both by region start would give them the same id. The first piece keeps the stable key,
later pieces carry the in-tape offset (they are newly cut pieces anyway).

### `Tape::covered_ranges`

Which frames in the tape were really copied from host samples.

Why the render snapshot asks for it: zero is not silence. The start-of-playback bridge, gap
holes and loop-wrap stitching leave frames we never received. Outputting them at weight 1.0
would cover the host's real playback; that is the mechanism of the "one click at 0.4~0.7 s
after start" symptom. Segments without coverage (old sidecars, test fixtures) count as fully
recorded, which is the existing semantics.

Why it exists as a separate reading: `raw_tape` always published coverage to the playback side
(holes fall back to the host audio), but the processed result reads `concat_planes()`, where a
hole is digital zero and the coverage does not travel with the source. So "not recorded" was
"not ours" in the raw tape but "recorded silence" in the processed result, with neither
fallback nor fade, and a hard cut on both sides of the hole. This reading is the wire that
repairs the broken link: it follows the source to the render input and then to the published
snapshot. Empty means "all recorded" (the old semantics).

Why the segment `base` is passed out together with the ranges: `lo`/`hi` are in-segment
indices, but callers need the frame's absolute tape position. Without `base` they would have to
infer it from "frames written so far", which no longer equals the position when the coverage
has holes: each hole shifts everything after it left by the hole length (measured 0.4~0.7 s).
The coverage uses the same definition as `covered_ranges`: only frames we really copied.

### `Tape::is_silent_range`

Whether this part of the tape is all zero (non-zero in any channel means not silent).

Why all channels: it used to look only at the first plane, so a piece with content only in the
right channel was judged silent and dropped whole. That is the hardest class to diagnose: the
user recorded something and the timeline is empty.

### `Tape::concat_planes`

Concatenates the whole tape into planes ready for rendering. Why here instead of in each
consumer: source PCM is the shared input of rendering and the waveform, and the rule "tape =
segments concatenated in order" must have one implementation. Two implementations drift,
showing up as "what is heard and what is seen are not the same audio".

## `segment_ranges`

Converts a fixed-size coverage table into a `Vec` (`overrun` or an empty table means the whole
segment). Why an empty table means "whole segment": that is the semantics of `coverage`, no
record = all recorded. Old sidecars, test fixtures and exhausted slots all degrade to the
pre-change behaviour through it.

The single-interval branch still returns a `Vec` (the other branches return several): a
dedicated `Box<[T]>` branch for the special case would cost consumers an extra check.

## `push_merged`

Merges a range into an ascending, non-overlapping list (adjacent or intersecting ranges merge).

Why one implementation: `raw_tape` and `Tape::covered_ranges` must give coverage of the same
shape. The former is what the playback side reads, the latter what the render input reads. Two
implementations would drift, and the drift shows up as "heard" and "computed" differing by a
few samples at the hole positions, the hardest class to track down.

## `build_tapes`

Builds tapes from all takes and reports how many segments were dropped.

Why drop segments instead of the whole take: a segment with NaN/Inf must not enter rendering,
but the other segments of the same recording are fine. Letting one bad segment erase the whole
recording would violate the existing discipline of `render/input.rs` (degrade item by item).

Why sort by `(take, index)` instead of input order: the take number grows with every recording
and the index is the recording order inside the take; together they mean "who was recorded
later". The input Vec order is only storage order, and after restoring a manifest it need not
equal recording order.

Why single-segment clusters are not composed: a single segment has no overlap to resolve, and
keeping the original segment keeps existing clip ids, source windows and offsets unchanged.

Why composition degrades: when the budget is insufficient the segments are not consumed and no
composed tape is produced; the existing `resolve` produces several clips, so the user can still
hear and see all the material.

Why the composed tape takes the largest take number in the region: `CapturePcm.version` uses
it as the cache generation. Adding a lap must advance the version, otherwise downstream might
reuse old PCM.

Why identity is read before moving the segment: the segment is an `Owned` segment; after it is
moved into a `TapeSegment` its fields can no longer be read, so the region identity must be
saved in locals first.

## `cluster_metas`

Groups segments (already in recording order) into clusters that overlap in project time.

Why overlap and not adjacency: "only the first 10 seconds and the last 10 seconds of the loop
were recorded" are two independent re-recordings and must stay two clips. Composition is needed
only when a later lap really covers part of an earlier one (the later lap overwrites the frames
it reached, the earlier lap keeps the rest).

## `compose_loop_cluster`

Composes one cluster into one PCM. A later lap overwrites only the frames it actually
recorded; unrecorded frames keep the earlier lap. Coverage is the union of the real coverage of
all laps (holes are not claimed). Returns `(composed segment, content fingerprint)`.

Composition must go from oldest to newest recording, otherwise the first lap would end up on
top. Coverage ranges are sorted by coordinate before merging: a later lap may write 0..40
before an earlier lap fills in 40..100, so arrival order is not coordinate order and
`push_merged` accepts only ascending input. Only frames really copied are claimed; a plane
shorter than declared is malformed data, and recording the uncopied range as coverage would let
the playback side treat zeros as "silence we recorded".

## `content_fingerprint_of_segments`

Fingerprint (first 8 bytes of BLAKE3) of a set of tapes (plain plus composed).

Why not `content_hash(segments)`: that hashes per segment, while a tape's content is the
segments concatenated in order. The same content with a different segment split should hit the
same analysis cache, so the concatenated planes are hashed.

## `sources_from_tapes`

Builds the source PCM table from tapes (shared by rendering and the waveform).

Why filter on `has_active`: a plain tape completely consumed by loop composition is no longer
referenced by any clip; publishing it would make downstream hold PCM that is never read.

Coverage travels with the source (T-S1-1): `concat_planes` writes frames we did not receive as
digital zero. Without coverage, downstream cannot tell that zero from "the user really was
quiet", outputs it at full weight and covers the host audio, with a hard cut on each side of
the hole.

## `frames_of`

Frame count of a project interval. Why a function instead of `(end - start) as usize`
everywhere: `Range` has no `len()`, and writing the subtraction in the wrong order
(`start - end`) on `i64` yields a huge unsigned number. One definition.

## `pieces_from_tapes`

Turns all tape segments into pieces to lay out. Why skip `active = false`: those were replaced
by a composed segment; laying them out again would make the same audio appear on the timeline
under two identities.

## `Piece::order`

Recording order, the only sort key of `resolve`.

Why not `(tape, offset)`: a plain tape may contain non-loop segments both before and after the
loop segments, while the composed tape's index comes after them; looking only at the tape index
would let the composed tape wrongly cover non-loop segments recorded later. `order` is the
segment-level recording order and is comparable across tapes.

## `TimelineSummary::loop_passes`

A diagnostic reading. Loop identity takes part in grouping and composition (overlapping laps of
one region are composed into one PCM), but the final overlap result is still decided by
recording order (see `resolved_pieces`). The number answers "how many segments of this material
were recorded in a loop", needed when investigating "why is one loop segment missing".

## `TimelineSummary::loop_regions`

Number of loop-composition regions (candidates for one composed clip each). Why separate from
`loop_passes`: the former answers "how many segments were recorded in a loop" (diagnostic), the
latter "how many composed sources exist" (projection result). One region can have many laps, or
no composition at all when the budget was insufficient.

## `project`

Projects the segments of all takes into one timeline. `bpm` comes from the caller (default when
the host tempo is unknown).

Why all takes instead of the "active take": when the user re-records a phrase, the expectation
is "that phrase is replaced", not "everything recorded before is gone". With all segments on
one coverage map, that follows from the rule itself, while "single active take" would let the
second recording replace the whole timeline.

Why invalid segments are dropped instead of reported as errors: audio with NaN must not make
the whole timeline disappear. The rest is fine and the user must be able to hear it. Drop and
count, consistent with `render/input.rs`.

Why the state is cleared first: `TimelineState::default()` ships a "Main" track (for the
standalone app's "new project"). Keeping it would leave a track that never has clips, and the
user would take the empty track for a missed recording.

Why compose is enabled on the capture track by default: `compose_enabled` is the master switch
for "process this track". While it is off, `hifigan_effect_flags` returns all false and effect
curves are stripped entirely by `gate_hifigan_effect_curves` (by design: the user hears the
unmodified audio). This track exists only to be processed; it is an editing track the plugin
created itself and the host has no "original sound" semantics to preserve. Off by default would
make "drawn parameter lines have no effect" the default behaviour, with only an empty result
and no explanation in the UI. Enabling does not change the sound before any line is drawn:
`does_clip_need_processor_render` returns false without curves, effects or rate changes, so the
vocoder never runs.

Why degrade instead of panic when the capture track is missing: this path runs on the host UI
thread (see the clip note below). With no capture track there is nowhere to put clips, so an
empty timeline is returned honestly instead of crashing.

Why silence is judged per piece, not per segment: a segment can be "sound in the first half,
silence in the second" (the user stopped playing). Judging per segment would drop the audible
part too. And the criterion is the whole piece, not per block: silence stays inside clips (see
the module notes); a piece with no audible content can only occur between two recordings or
when the whole recording is silent, and the former should be empty anyway.

Why the clip name carries the duration and not the start: the position is already drawn on the
timeline, so repeating it wastes a column; the user wants to read "how long is this piece". The
index still answers "which piece", it is independent of position, so it stays.

Short clips cannot fade 2 ms on both sides (the fades would overlap), so the fade is clamped to
half the length.

T-A1-5: the 2 ms edge fade is added only on the real outer edges of the take. When a hole cuts
a take into two pieces, the boundary in the middle is not "content start/end" but "the stretch
we did not record". A 2 ms fade there would stack on the 20 ms equal-power transition at the
coverage boundary and form a double ramp ("drop to zero, climb back"), heard as a swallowed
2 ms and polluting diagnostics (it looks like a badly joined coverage edge). Internal
boundaries are handled by the single implementation in `edge_gain`.

Why `duration_*` is the length of the whole tape: it means "how long is this media", not "how
long is this piece"; the piece length lives in `length_sec`. They used to share one quantity,
which contradicted itself once the source window differed from the whole (after any cut).

Why degrade instead of panic: `build` is called on the `capture_status` path, which runs on the
host UI thread without `catch_unwind`. A deserialization failure would cross the C ABI as an
unattributable host crash. Consistent with the item-by-item degrade discipline: log one error,
skip this piece, continue with the rest.

Content identity = source key + fingerprint: `source` is `capture://{take}` or
`capture://loop/{start}/{end}`. The session rewrites material paths into session-private
materialized paths (`hfs-ui-{pid}-{N}-`), while the analysis cache reads the
`content_fingerprints` (PCM hash) for `content_id`. The source key is stable, the fingerprint
changes with content; both are required.

## `project_tapes`

Projects the timeline from already-built tapes. Why exposed separately: `CaptureStore` needs
the timeline, source PCM and content fingerprints in one projection pass; calling `project`
for each would repeat the loop composition (possibly tens of MB) several times. Only plain
tapes count raw segments: composed segments also carry `loop_start`, so counting them again
would double the number.

## `project_map`

Segment-wise map from tape frame to project frame (same coverage result as the projection).

Why share `resolved_pieces` with the projection: the map answers "where in the project is this
tape frame", and "which frame belongs to which piece" is exactly the overlap relation. A second
interval implementation would diverge from the projection on shapes like "re-recording covers
the first half", and then the sound would be read at one position while the UI draws another.

Order: by take number, then in-tape offset. Readers hit by tape frame, so order only affects
log readability.

## `raw_tape`

The unprocessed PCM of the material: projected pieces laid at their project positions as a
snapshot (the "raw tape").

Why copy samples directly instead of reusing `mix_plain_regions`: that function serves the ARA
path, and its `start_in_modification_time` follows the host's unit convention (see its notes
and `the_plain_path_converts_the_project_rate_before_indexing_the_source`). Capture intervals
use our own unit (seconds at the source rate); the two differ. Reading with it was measured to
treat "seconds" as "sample indices" and lay out a staircase of garbage, which sounds like
noise. The raw tape means only "play the captured samples back as they are", so copy samples
directly: no unit conversion, no resampling, no interpolation, hence no way to go wrong through
a convention mismatch.

Why the largest sample rate is the output domain: capture stops a recording when the sample
rate changes, so the rates of one batch of material are always equal; taking the maximum is
only a fallback and changes no semantics.

T1, true coverage in the host frame domain: only frames copied from host samples go in. Empty
means "the whole snapshot counts as recorded" (the existing semantics of old sidecars and the
ARA path). Each piece is converted to the output domain with its own sample rate (identity at
equal rates, proportional otherwise).

Holes must not move later samples forward: the destination position is determined by the
frame's absolute position on the tape (`segment_base + local`, minus the piece start), not by
"frames written so far". The latter was used before; each hole in the coverage table then
shifted all following content left by the hole length (a 0.4~0.7 s offset was measured, and
only on material with holes). Mono capture fills both output planes with the same content
(same expansion as `pass_through`). Merging follows the same discipline as the composition
path: only bit-identical content is merged, and merging returns the budget.

## `LeadIn`

The lead-in reading of one recording: how many frames before our claimed ownership we did not
receive.

Why it exists: the two causes of the "click at 0.4~0.7 s after start" symptom (the coverage
table claimed untrustworthy frames / the coverage table is right but the fallback target is
empty) can be told apart on one log line:

- `synthetic_frames` > 0 and `first_signal_sec` is about equal to it: the coverage table is
  right and that stretch is really not ours. If the click remains, the problem is the fallback
  (R2).
- `synthetic_frames` == 0 and the user still hears the 0.4~0.7 s click: the coverage table
  wrongly claimed that stretch (R1 was not fixed).

Both readings only read facts and change no behaviour.

### `LeadIn::false_hole`

A false hole: non-zero samples exist before `synthetic_frames`. The coverage table should only
claim "we copied this stretch". If it excludes a stretch of real recording, the playback side
falls back to the host's own sound there (parameter lines have no effect) and switches source
at the boundary, which is the user-heard click at 0.4~0.7 s. Round 23 was exactly this:
`trusted = [31568, ...]` declared 0.658 s of real music a hole, and the only way to find it
was the user listening again. This assertion turns the same thing into one ERROR line.

`lead_in` allows a tolerance of one frame: `synthetic_frames` and `first_signal_sec` are both
rounded to frames, and one sample at the boundary must not be counted as "all ours".

## `source_id`

Material id: one source per take. Why not one per segment: a clip can span segments (see the
module notes) but can reference only one source, so one source per segment cannot express a
cross-segment clip. The take number is required: two recordings have different content, and a
shared id would let this recording reference the previous take's source.

## `clip_id`

Clip id. Stable: the same in-tape audio of the same take always gets the same id.

Why the key is `(take, in-tape offset)` and not the projection index or segment number:
re-recording shifts all later pieces back and changes every index, so the user's selection and
edits on a clip would land on another clip after re-projection. The segment number changes with
the memory container split (8 seconds per segment), which has nothing to do with content.
`(take, in-tape offset)` only says "which part of which recording"; uncovered pieces keep their
id and covered pieces should get a new identity anyway.

## `clamp_timeline_to_project`

Clamps negative-start clips of an already assembled Capture timeline to project 0.

Why this layer besides the projection: old projects and sessions may have projected negative
start clips before the fix. When the renderer gets a negative start it only clamps the window
start to 0 and does not shift the source window. This applies the same clamp on the Capture
render input (window, source offset and fade-in/snap offsets move together), so even if the
projection layer is bypassed, raw and processed do not differ by a pre-roll. Fade-in and snap
offsets are relative to the clip start; when the start moves forward by `pre`, they move by the
same amount. Returns the number of clamped clips (the caller logs it once, rate limited).

## `clamp_piece`

Clamps a negative project interval into the material domain `[0, inf)`.

Why the projection also does it: capture no longer writes negative starts (pre-roll is clamped
on entering capture), but takes restored from a sidecar of an old project can still have a
negative origin. When the renderer clamps the window start to 0 it does not shift the source
window, so content would move forward by a pre-roll. This clamps the interval and the source
offset together at the single projection entry, so `project` and `raw_tape` see the same domain.

## `resolve`

Lays pieces out as disjoint intervals by "the later wins".

The sort key is the segment-level recording order `order`, not the project position: the
"later" in "later wins" means recording order. Sorting by position would invert the rule: a
piece earlier in position but recorded later would be laid first and then covered by a piece
later in position but recorded earlier. The last lap of a loop recording would lose to the
first lap, and a re-recorded phrase would lose to the phrase it replaces.

Why not `(tape, offset)`: a plain tape may contain non-loop segments both before and after loop
segments, and the composed tape's index comes after them; looking at the tape index only would
let the composed tape wrongly cover later-recorded segments.

## `coalesce`

Merges pieces that are contiguous in both the project direction and the in-tape direction: they
are one continuous piece of audio.

Why "the same segment" is no longer required: that treated the boundary of the memory container
as a content boundary. A 40 second recording (5 segments) became 5 clips on the timeline, and
"why was it cut into 5 segments" means nothing to the user. The tape (`Tape`) already makes
offsets continuous across segments, so that restriction disappeared.

Why both directions: requiring only project-direction continuity would glue together two pieces
that are adjacent in the project but jump on the tape, while a clip's source window is a
contiguous interval. The window would cross material that does not exist and render wrong
content.

Why the same take: segments of different takes are different recordings. Even when they are
adjacent in the project and continuous in tape offset, merging them into one clip would lose
"which recording is this", and the take number is the identity on curves and in the manifest.
