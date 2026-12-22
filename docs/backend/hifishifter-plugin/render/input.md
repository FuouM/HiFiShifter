# input.rs

Source: `backend/hifishifter-plugin/src/render/input.rs`

Frozen synthesis input: only Rust values and `Arc`s of authorized PCM, no document lock and no
call into the host ARA interface.

## Why the snapshot rates are fixed at 44.1/48 kHz

Internal synthesis produces snapshots at those two tiers. When the host uses another rate,
`PlaybackSnapshot::copy_block` resamples linearly to the host rate (`vst3.rs::setupProcessing`
records the authoritative rate and `ExtensionOwner::snapshot_index_for_rate` picks the best native
tier: integer multiples first, otherwise the nearest). This is a **deliberate degradation**:
audible and slightly colored is far better than "no snapshot, so the whole plugin is silent". A
true "render the internal snapshot at the host rate" (removing that resample) means
parameterizing synthesis, cache and budget by host rate and is a separate piece of work; until
then the two fixed rates in this file are the authoritative design and do not change with
`setupProcessing`.

## `RenderOutcome`

"No renderable content this round" and "render failed" are two different things. The old
signature wrote the former as `Ok(empty snapshot)`, but an empty snapshot is a **real publish**:
it overwrites the last good snapshot, playback falls back to the host original on the spot and the
user hears "processing vanished". Writing it as `Err("timeline has no renderable clip")` instead
turns "the host published an empty model for a moment" into red status-bar text. Neither is right:
**publish nothing this round**.

That shape is **normal**, not a fault: during the seconds of dragging a clip the assembler produces
a structurally legal empty round every few hundred milliseconds (`item map: attached=2
unbound=1`, `renderer assignment regions=0`). Treating it as an error makes the status bar flash red.

`Silence` is the third state: a MIDI item has no audio source in ARA, so for a MIDI-only project the
region set is empty and the render span is 0. The old code filed that under `Nothing`, which means
"still waiting", so the session actor reported `NoRenderableClip` after 10 s of empty rounds and the
user saw "No audio reached the renderer for 10 s". But that project is silent by nature: no audio is
the **correct result**, not a fault. Separating it from "still waiting for the host" keeps the
watchdog from raising false alarms. `into_snapshots` is test-only because the two production publish
paths **must** distinguish `Nothing` explicitly (it must not overwrite the last snapshot); blurring it
into an empty list is exactly the defect fixed in that round.

## `without_unpublished_sources`

Rendering used to demand PCM in `sources` for **every** `source_path` on the timeline and fail with
`Err("host PCM unavailable: <id>")` if one was missing. But `sources` is published **one by one** as
the host grants access: as long as one clip on the same track had no source read yet (not
authorized / read failed / on another take), **the clip being edited** could never render either.
The shape measured on macOS: the selected clip was `...-ARA-test.wav` while the UI reported another
clip on the same track, `Default_5.wav`.

It returns `Option<TimelineState>` instead of always cloning because most renders have no missing
source and then must borrow the caller's timeline as is (zero copy); only dropping clips clones.
"Nothing left" is not reported here because the error wording belongs to the caller (render wants
`host PCM unavailable`, export has its own context); this function only answers "how many are left,
who is the first missing one".

## `RenderInput` fields

- `project_sample_rate`: the unit of `AraPlaybackRegion` modification time is decided by the host:
  when asset and project rates differ the host scales it by the project rate. Without a kernel render
  (`timeline == None`), `mix_plain_regions` locates source samples directly with it, so it must know
  which rate to divide by.
- `window`: whole-span materialization costs memory proportional to the **span**. Short projects
  render the whole span (byte-identical to before); long projects render only a stretch near the
  playhead, so the span decides "how many windows" and no longer "can it be rendered at all". Frames
  outside the window **declare no coverage** in the snapshot and playback falls back to the host
  original by the existing rule (see `PlaybackSnapshot::covered`).
- `has_unpublished_sources`: it must be answerable before rendering. The duplicate gate (I8) counts
  "the same version **rendered** again", and "the host has not handed this material over yet" is not
  a render at all: it always ends in `MissingSource`, and **the source arriving changes no component
  of `PreparedVersion`** (model / edit / epoch / assignment / keys all stay). Counting such rounds into
  the gate would make the gate suppress the very round that recovers as the source arrives; after
  that every round is "the same version, N-th time" and an already renderable timeline stays stuck at
  "not applied" forever. It is the same discipline as `note_first_snapshot_attempt` ("do not count
  this tick as failed while the material has not arrived"), with the criterion widened from "racing
  for the first block" to "the duplicate gate".

## `snapshot_covered`

Capture has several shapes of "we did not get the samples": the start-up window bridge, dropped
blocks, loop-wrap tailoring. In the material they are digital zeros; in `Segment::coverage` they are
**absent**. `raw_tape` always reported this coverage honestly, but the **processed result** never
did: it reads `Tape::concat_planes()` where the coverage is lost. Playback therefore took "we did not
record" for "silence we recorded" and output it at full level, neither falling back to the host
original nor fading at the edge: a hard cut on both sides of the hole. The user heard "a click at
0.4~0.7 s after start" (the start-up window is the largest hole) and random clicks during playback
(small holes left by every resync/dropped block while recording).

Nothing is "repaired" here: the hole means "we did not record it" and the right semantics is "leave
this stretch to the host original", not "invent a stretch". The function describes the facts and
lets the playback side's existing fallback and fade mechanisms take over.

**Empty = everything counts**: sources without coverage information (the ARA path: the host
authorizes the whole asset) and windows that are fully covered both return empty, exactly as before.

Inside it: the active take's rate is used because it is the authority of the source window (the
flat projection's `clip.playback_rate` is only a product of `normalize_takes()` and can be 0 before
the deserialization boundary; a wrong rate would draw holes on the wrong frames, worse than no
coverage). Reversed/looping sources fall back to "everything counts": reversal mirrors the source
window and loops wrap modulo the whole media, both more complex than expressible here; they are
**not** the site of this defect (Capture clips are always forward and non-looping), and guessing an
approximate mapping would create false boundaries on real holes. Falling back equals the pre-change
behavior and introduces no new error direction. Sorting before merging: segments can overlap and
need not be ordered by time, so accumulating "merge with the previous" would give a **non-ascending**
list while `is_covered` binary searches it; a non-ascending table swaps "has source" and "no source"
at random, a worse failure than the original defect. A fully covered window returns empty ("all
counts", same as the old semantics, and no extra equivalent boundary for `edge_gain`).

## `source_frame_window`

There is one criterion: take the union of `hifishifter_kernel::mixdown::clip_source_read` per clip,
the **same function** the kernel slicing uses. Two sides each deriving a window drift, and the drift
shows up as "some stretch of audio becomes an out-of-window error" or worse, a stretch silently
clamped. Why not shrink by "this clip is outside the window": that skip condition belongs to the
kernel (it also judges mute, gain, audible track, length validity); a copy here would **under-read**
once it drifts, while over-reading at worst goes back to the pre-windowing "whole source" and is not
a regression.

## `MixRequest`

The seven values correspond one-to-one on the two paths; passing them separately would hide
differences like "the export path forgot to pass a stretch algorithm". Packed, both sides share one
convention and drift becomes a compile error.

## `has_audio_content`

Criterion: if the host already published regions there is content (a region is audio itself);
otherwise look at the kernel timeline: a clip with `source_path.is_some()` and
`midi_content_kind().is_none()` counts; with neither there is **no audio content**. Why
`midi_content_kind` and not `source_path`: a MIDI take may also carry a `source_path` (an imported
.mid lands on the source file name) but **produces no audio**; counting it as audio content would
keep MIDI-only projects on the "waiting for render" branch, which is exactly the 10-second false
alarm this round removes.

## `native_sample_rate`

Only one tier is rendered: the old implementation always rendered 44.1k + 48k, doubling memory,
while `PlaybackSnapshot::copy_block` already resamples non-native rates linearly. The host rate is
declared in `setupProcessing`, so "which tier to render" is fully decidable; the rule is identical to
`ExtensionOwner::snapshot_index_for_rate` (integer multiples first, then the nearest). The rendered
snapshot is shared by **two** publishers (`SnapshotPublisher::publish_shared`), so a host project rate
change needs neither a re-render nor a second buffer.

## `render_with_progress_and_cache`

The cache is a parameter rather than a `RenderInput` field because the contract of `RenderInput` is
"frozen Rust values, no document lock"; a cache handle as a field would make it a second shape, while
a parameter makes "who borrowed the document's cache" obvious at the call site. A cache hit pays no
budget for the source because that interleaved copy was already billed once in the document (see
`render::interleaved`); this is exactly where "52 instances rendering the same source at once" drops
from 5.7 GiB to a few hundred KB.

Inside the body:

- Not an empty snapshot for "no regions": see `RenderOutcome` (publishing an empty snapshot would
  replace the last good one).
- "No clip at all" is handled **before** the validation: `validate_regions_with_fades` looks up the
  source per region, and during the seconds of dragging a clip the regions still point at the previous
  generation's source, so it reports `unsupported host region: MissingSource`, a purely internal
  diagnostic that belongs neither in the status bar nor in a failed round. No clip means no work.
- Why the host project rate and not a hard-coded 44100: the argument only converts **playback-domain**
  seconds into output frames; hard-coding 44.1k at 96/192 kHz miscomputes origin/end and shifts the
  whole snapshot. `setupProcessing` gives the authoritative project rate; 44100 is the existing default
  tier when absent. It is rounded because it is used only for seconds-to-frames conversion, the same
  integer domain as output frame numbers.
- A source that is not published yet is not "the host gave something unsupported": it is a
  **retryable** transient failure and its wording must be the same sentence as the clip-level one
  (`host PCM unavailable`). It used to be wrapped into `unsupported host region: MissingSource`, a
  purely internal diagnostic that users cannot understand and the frontend cannot tell "wait" from
  "change something"; long texts in the status bar are the source of the "flash of red text".
- Why not fail the whole render: this code used to take min/max over all clips and then
  `if start < 0.0 || !start.is_finite() || !end.is_finite() { return Err("unsupported host position") }`,
  so one bad clip failed the whole render, and the caller (auto-apply) sets `settled` after 8 retries
  and **stops auto-render permanently**; the user sees "sound stuck at the old version, UI never
  updates". Worse, an empty list also hit it: `fold(INFINITY, min)` over an empty list is `INFINITY`,
  so "no renderable clip" was reported as "host position unsupported", pointing the log in the wrong
  direction. Now it degrades per clip: clips with non-finite geometry stay out of the render (the
  mapping layer already skips them by `SkipReason`; this is a backstop); the window start clamps to
  non-negative (the part before 0 cannot be published anyway, and clamping keeps content aligned);
  with no clip left an **empty snapshot** is published, which is not an error.
- A missing source silences only **that clip**: `without_unpublished_sources` holds the criterion and
  the reasons; here only "none left" is a real fault, which the UI uses to keep reporting
  `source_read_failed`. The two branches differ completely: `Some(id)` means "that clip's PCM is not
  published yet", retryable and something the user should know; `None` means "this round's timeline has
  no clip at all", which is not a failure but **no work this round** (see `RenderOutcome`).
- Window clamp changes only the render range, not the timeline: frames outside clips stay
  silent/uncovered.
- Source window: only the stretch this round really reads. `required` counts only **newly
  allocated** things: output planes + workspace + **windows not covered by the document cache**. The
  old implementation counted the **whole source** and really copied it each render, so 52 instances x
  112 MiB blew through the 4 GiB explicit budget, while each instance only really reads the slice of
  its own region (0.3 s is about 115 KB, a ~1000x difference). The identity is independent of the
  window (id + generation + fingerprint), so the DSP cache still recognizes "the same generation of
  content" when two instances take different windows of one source (see `SourceIdentity`). Without a
  cache this round really pays once for the window (export path and tests); it must bill as usual, or
  the "no document cache" shape becomes an **unbilled** bypass.
- Merge before wrapping in `Arc`: `compact_mono` frees the right plane in place and refunds quota,
  which needs unique ownership; after sharing there is none (see
  `SnapshotPublisher::publish_shared`). Both publishers share one PCM: one render, one memory, and no
  re-render on a rate change.

## `estimate_bytes`

It is an estimate because it only chooses between "whole span" and "window"; the real pre-flight is
still `required` in `render_with_progress`. An estimate that is too high only brings the window in
early; one that is too low is caught by the pre-flight (an error is returned), never silently wrong.
The source term is 0 because the interleaved view of the source is held and billed once by the
**document-level cache** (`render::interleaved`) and a single render only borrows its `Arc`. This
estimate must use the **same convention** as `required` in `render_with_progress`; when they differ,
`plan_render_window` always judges "whole span fits" and the window fallback never takes effect: the
real `required` was 117 MB while the estimate was 345 KB (about 340x underestimated), and the field
log had **not one** `[render] span=... does not fit in the PCM budget` line.

## `interleaved_sources` (export)

Same discipline as `render_with_progress`: export also treats "source missing" as "that clip is
silent"; export, even more than preview, must not fail as a whole because another clip on the same
track is not authorized yet. The window is again taken by consumption: an export span usually covers
the whole clip, so the window is often the whole media (equivalent to before windowing), while a
request to export "only a short stretch" now pays only for that stretch.

## `mix_interleaved`

Why playback and export must share this one: rendering per clip with its own source-domain
parameters and accumulating by host position is the only correct algorithm for "several (overlapping)
clips on the same track". If export wrote its own copy the two would sooner or later drift, with the
symptom "the exported audio differs from what I heard", which is worse than offering no export.

Why read the kernel's resolver instead of hard-coding SoundTouch: the stretch algorithm is a **user
setting** (the plugin receives it through `update_project_stretch_overrides` and shares the runtime
settings with the standalone app). This code used to hard-code `SoundTouchDll`, so changing the
stretch-algorithm menu in the plugin had **no effect**: a setting that looks active and is actually
ignored is worse than a menu that is plainly disabled.

Gain scope: in ARA all three gain layers are applied by the host; in Capture the timeline belongs to
the plugin and this process must apply all three. Folding the two forms into one constant would make
Capture fader/clip gain "visible but silent".

`place`: why the offset is `i64` and not `usize`: a clip may **start before the window start**
(the playhead dragged into the middle of a long item, or window-by-window rendering). Then
`clip.start - start` is negative and `as usize` would **saturate it to 0**, pasting that content at
the window start and shifting the whole stretch right. The correct handling skips the clip's first
`-delta` frames so the in-window part lands at the right place. The parameter branch renders
`[0, clip.length]` (local zero) while the caller wants `[start, end]`; the two coincide only when the
window start happens to equal the clip start, so without placing, the whole clip would be pasted at
the window start. Placement and offset use one implementation. A zero-length clip is not an error:
the host allows dragging an item to zero length and it contributes silence; it must not fail the whole
timeline (the old code reached the length check and reported `invalid kernel output`). When the
source tail is clamped the kernel only returns the readable part and the missing tail is silence by
ARA's definition; pad instead of failing, because an out-of-range source window must never cost the
whole timeline.

## `export_range_to_file`

Feasible inside the plugin because ARA has **no role restriction** on audio reads
(`ARAInterface.h:1784-1789`), the authorized PCM is in `self.sources`, and the encoder lives in the
kernel (`encode::create_encoder`). The ARA form had **no such path at all** before: the user finished
processing in Cubase and could not get a file out, the largest item in "the ARA form is incomplete".
