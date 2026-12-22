# snapshot.rs

Source: `backend/hifishifter-plugin/src/render/snapshot.rs`

Immutable playback snapshots. Real-time readers only enter an atomic read region; retired
buffers are reclaimed by the non-real-time publishing thread. Also holds the layered copy that
substitutes the snapshot into the host's audio only where the snapshot really covers it.

## `PlaybackSnapshot::covered`

The old contract was "`[origin, origin+len)` is entirely ours", so every zero in the snapshot
overwrote the host original at weight 1.0. But zeros come from two sources: "we recorded
silence" and "we never got the samples" (start-up window bridge, gap holes, loop-wrap tailoring).
The latter must fall back to the host original, which is what was really playing then. Empty
`covered` keeps the old semantics (whole snapshot covered) for the ARA path and legacy tests.

## `PlaybackSnapshot::content_fingerprint`

Depends only on sample rate, origin and sample values, never on the number of publishes.
`generation` answers "how many publishes". If one asset is re-synthesized (curve unchanged, only
the version number moved), `generation` advances and the audio thread would think the source
changed and arm a 64-frame seam, the periodic click users heard. The real criterion is content:
same content means no fade. Sampling up to 65536 points is enough because any real edit changes
the rendered samples; the cost does not depend on the asset length.

## `LayeredProbe`

"Which frame belongs to the snapshot" is known only inside the mix loop (the coverage table is in
the snapshot domain, the block in the host-frame domain, and the conversion exists in one place).
A caller that recomputed it would be a second implementation, and two implementations drift: the
symptom is "the log says no hole, the ears hear a click". `merge` exists because a host block can
be split at the loop boundary into two layered copies: uncovered counts add, edge flags OR, peaks
take the max.

## `validate_regions_with_fades`

A source window beyond the source end is something the host may legally send: when the asset
sample rate differs from the project rate, the host scales the modification time by the project
rate (measured on Cubase 15: a 48 kHz asset in a 44.1 kHz project gives `durationMod=34.610703`
and 34.610703 x 44100 equals the source frame count exactly; multiplying by the source rate 48000
yields 8.2% too much). Returning `InvalidGeometry` used to mean that **no clip of the whole
timeline could be published**, shown as "not applied: unsupported host region:
InvalidGeometry". ARA defines reading past the source end as silence (the host's own reader does
the same), so out-of-range simply reads as silence. The mapping layer already clamps the window
to the source length at the origin and logs the numbers (`ara/mapping.rs`), so it is not
recomputed here; the fallback for out-of-range lives in `mix_plain_regions` (silence) and, on the
kernel path, in `formant_cache` which clamps to `total_sec`. The allocation size comes from the
playback domain and is independent of whether the window is out of range.

## `mix_plain_regions`

The unit of `startInModificationTime` is decided by the host: when asset and project rates
differ, the host converts it with the **project** rate (Cubase 15 measured). Locating a source
sample from "project time" must therefore divide by a rate ratio, not use `source.sample_rate`
directly (that silently assumes the modification time is in source-rate seconds). `None` means
the project rate is unavailable and host units are read directly, as before; this path is used
only when there is **no kernel render** (`RenderInput.timeline == None`); the kernel path is
already converted by `ara::mapping`.

Why past-the-end writes silence instead of repeating the last sample: the old code clamped
`first`/`second` to `len()-1`, so an out-of-range stretch repeated the last sample forever, a DC
run that sounds like a click or hum.

## `RetainedSnapshot`

A retired snapshot can only be freed once the readers that read **it** are gone. A global counter
cannot do that: during playback the audio thread is almost always reading the **current**
snapshot, so a global count is never zero, retired snapshots are never reclaimed, the budget fills
up and the next `publish` fails with `BudgetExceeded`, shown as "nothing can be changed during
playback". A per-snapshot count separates "reading current" from "reading retired".

`snapshot` is an `Arc` because one render produces one PCM that **both** publishers (44.1k / 48k
tiers) must read. Sharing the buffer avoids a copy and avoids leaving one tier empty, which
would turn "host changed project rate" into a stretch of silence. See `publish_shared`.

## `SnapshotPublisher` fields

- `registering`: `enter` is "load pointer, then increment that snapshot's reader count", with a
  very short window in between. If reclaim looked only at the per-snapshot count it could judge
  "no readers" inside that window and free a snapshot whose pointer was just loaded.
  `registering` closes the window: `reclaim` only frees when it is 0. It covers only a few
  instructions, so waiting for it is really short.
- `past_end`: counts blocks whose requested range ran past the current snapshot end. It is
  separate from `misses`, which advances only when there is no snapshot at all. "Snapshot
  exists, playhead walked out of its coverage" returns `0.0` sample by sample, which sounds like
  a silence break, and used to be completely absent from the readings; mixed together, the
  field could only guess "not finished computing or ran past the end".
- `last_sample`: window rendering must answer "where is the playhead now", and only
  `copy_block_at` knows. The audio thread does one relaxed store (no lock, no allocation); the
  actual judgement is left to the session actor. The raw frame is also exposed because the
  `[click]` ledger needs frames to judge whether a block follows the previous one; seconds are
  for humans, frames are the criterion.
- `content`: coexists with `generation`. `generation` still has to express "published" (the
  version gate and `is_ready` convergence depend on it advancing monotonically), while "do we
  need a seam fade for this swap" must ask the content. Merging them into one number would make
  "re-synthesizing the same content" look like a source change.

## `SnapshotPublisher::default`

The limit is derived from the global budget rather than hard-coded to 512 MiB. Each owner has
**two** publishers (two output rates), and with many instances on a folder track "512 MiB each"
would suggest a ceiling of N x 1 GiB. The only authority is
`hifishifter_capture::budget::global_budget`: `publish` reserves from it every time, so the
process-wide sum is always clamped by it. The per-publisher limit is only a local sanity cap
equal to the global limit: one publisher cannot be bigger than the whole budget, and no second
stackable quota is created.

## `SnapshotPublisher::diagnose`

`#[cfg(test)]` because its production consumer (host-link diagnostic IPC) was removed together
with the "workspace export folded into the Capture session" change. Only integration tests use it
now, to report publisher state in assertion messages. Under `-D warnings`, a non-test build would
fail with dead code; pinning it to test builds keeps the failure diagnostics without shipping dead
code. If a diagnostic IPC returns, restore it as `pub(crate)`.

## `SnapshotPublisher::clear` / `invalidate_generation`

`clear` is for "this instance never renders again" (document closed, editor stopped). Host-edit
invalidation uses `invalidate_generation`, otherwise emptying `current` would make every audio
block of a bound instance write pure zeros, which the user hears as intermittent complete silence.

`invalidate_generation` exists because the revision gates (`processed_ready` /
`raw_tape_ready`, and `PreparedVersion` on the ARA side) compare generations to decide "is this
snapshot the current content". A host edit must invalidate that comparison to trigger a re-plan,
but must **not** also revoke the audible snapshot: after revocation `copy_block_at` writes zeros
sample by sample, and a bound instance is fixed at `layered == false`, so there is no fallback.

## `SnapshotPublisher::reclaim`

Reclaim criterion: a retired snapshot is freed only when the readers that read **it** have all
left (per-snapshot count zero), not when the whole audio thread is quiet. Waiting for
`registering` to reach zero only closes the very short window in `enter` (a few instructions).
The wait is bounded: `registering` is nonzero only between two instructions of `enter`, so a spin
or two is normal; if a reader is preempted inside the window, return at the limit and leave the
reclaim to the next call (no blocking, no allocation, no freeing of a snapshot that still has
readers).

Unknown total: when `storage_bytes()` fails (only on `usize` overflow, practically impossible)
the old total is kept instead of writing `usize::MAX`. This path runs on every
`publish`/`has_capacity`, so `unwrap` would poison the publisher lock and hang the whole audio
chain. `usize::MAX` is also wrong: `publish` judges capacity with `retained.1 + bytes <= limit`,
so MAX would reject every later publish forever with no reset path, turning a theoretical overflow
into "nothing can be changed during playback". Keeping the previous valid total means "no change
can be computed this time".

## `copy_block_at`

- Output shapes: 1 or 2 channels. The internal snapshot is always stereo; stereo output takes
  tracks one by one, mono output takes the **average** of left and right (dropping the right
  channel is lossy, the average is the right downmix). The old code accepted only 2 channels, so
  `process` failed on mono tracks and the host **silently bypassed** the plugin, while vocal tracks
  are very often mono.
- Proportional resampling: internal snapshots exist only at 44.1/48k. For other host rates
  (96k/192k projects) the old code treated "rate differs" as "no snapshot" and the whole plugin
  **output silence silently**. Linear interpolation resamples to the host rate: a **degraded path**
  (audible high-frequency imaging at high rates), but "audible, slightly colored" is far better
  than "nothing". A real multi-rate render pipeline is separate work (see the `setupProcessing`
  comment in `vst3.rs`).
- Offset: the host need not cut blocks at loop boundaries; the second half of a block must be
  written at the matching offset of the output buffer rather than overwriting the first half from 0.
- Any channel count: the host may give a 5.1 / 7.1 bus (see `audio_abi::validate_bus`). Only the
  **first two** channels are processed; the others keep the silence already written by the caller
  (`clear_outputs`) and are recorded in the silence mask. Rejecting the whole bus would make the
  host kick the plugin out of its slot.
- Silence mask: why not `1 << declared.min(64)`: for `declared >= 64` that is `1u64 << 64`, which
  panics in debug (shift overflow) and is undefined in release. Hosts with more than 64 channels
  are very rare, but this path runs on the **audio thread**, and one panic takes the whole DAW
  session with it. The all-silent mask is `u64::MAX`, which is also exactly "all channels silent".
- T21: `sample` is a **host** frame (project seconds x host rate) while `origin_sample` is a
  **snapshot** frame (project seconds x snapshot rate, see `render/input.rs`). The old code
  subtracted them directly, with an error of `origin x (1 - ratio)` frames: invisible at
  44.1/48 kHz where ratio is 1, but in a 96 kHz project (common in REAPER) the whole take shifts.
  Convert to the snapshot domain first, using the same convention as `copy_block_layered_at`:
  both functions must interpret the same field identically.

## `copy_block_layered`

"Range silence" and "outside the range" must be distinguished: `copy_block` writes zero outside
the range too, and the caller cannot repair that afterwards because the two zeros look the same.
Capture wants "the recorded stretch is replaced by the processed result, the rest stays host
original", and that distinction is only knowable before writing. The decision is per frame
because snapshot and host blocks are not aligned: a recording can start and end on any frame, and
so can the first frame of a host block. With no snapshot the whole block takes the input, so
"just finished recording, synthesis not ready" is host original rather than silence. That is
another reason this function exists: it makes "no output" impossible.

## `copy_block_layered_at_probed` internals

- The window-render anchor has the same accounting as `copy_block_at`: a layered copy is also
  "the audio thread read some project position"; omitting it would leave the ledger's position
  reading stuck on the previous block on this path.
- Why snapshot reading is kept separate from host input: the coverage boundary needs both **at
  once** to crossfade. The old `read` returned the input directly outside the snapshot, so the
  caller could no longer tell "no snapshot here" from "snapshot value happens to equal input".
- T-S1-2: all coverage boundaries are computed in the **snapshot frame domain** and anchored on
  the real first/last covered frame. The outer edge of the snapshot is the switch point between
  "host original" and "processed result"; it can fall in the middle of a block and must crossfade
  within an edge band, or it is a waveform step. `origin_sample` is a snapshot frame and `global`
  a host frame; subtracting/adding them directly shifted the bands by `origin*(1-ratio)` frames at
  non-native rates, so the coverage edge became a hard cut. Now the whole block logic is in the
  snapshot domain: `snapshot_frame(offset)` converts host frames and the coverage table, holes
  and bands all use it. The anchor must be the **first covered frame**, not the snapshot start:
  the start-up window bridge leaves a stretch **we did not record** at the beginning of the
  asset. The snapshot start can then be 0.4~0.7 s before the first covered frame, so a ramp
  anchored there has long finished and the user still hears a hard start at the content start.
- T16: the two edges use **different widths** and **equal-power** weights. The start edge is the
  switch "host original -> processed result", and both sides are **uncorrelated** signals (dry
  voice vs. neural vocoder output). A linear mix has only -3.9 dB energy at the midpoint: that
  is not a fade but an audible energy dip (the user describes it as a click). Equal power
  (cos/sin) is the right way to overlay two uncorrelated signals. The start edge may be 20 ms
  (once per take), while the end edge and internal edges stay at 64 frames; widening the
  internal edges too would be hiding position errors under a bigger blur, which is explicitly not
  done. The start edge is clamped to half the snapshot length: a very short snapshot (test
  fixture, clip trimmed to dozens of frames) with a fixed 20 ms fade would lie wholly in the
  transition band, which attenuates the content; the half-length clamp keeps "transition band +
  stable section". The end edge is clamped to 1/4 rather than 1/2: both edges need a stable
  section, or the two ramps join into one triangular envelope (the whole content attenuated);
  1/4 each keeps at least half of the span at full level.
- T1: real coverage edges. Without coverage there are only the first and last edges (old
  semantics); with coverage every "uncovered -> covered" flip is an edge. Both sides of a hole
  are host original and do not mix; only the "original -> processed" flip needs a fade. A fixed
  stack buffer is used instead of `Vec`: this is the **audio thread**, and a `Vec` allocation per
  block would be an unpredictable latency spike (and it happens whenever the material has holes).
  The number of holes has a hard upper bound: `covered` comes from the recorder's
  `COVERAGE_SLOTS = 8` ranges, so at most 7 holes.
- Short snapshot: a snapshot shorter than two fade bands has no stable middle section; fading
  would attenuate all of it, so it is hard-cut. Adding a fade here was tried: an equal-power band
  of `span/4` puts the whole 2~4 frame snapshot in the transition band, and
  `layered_copy_substitutes_only_the_snapshot_span` and similar cases regressed immediately; that
  contract ("the recorded stretch is replaced, the rest stays original") is worth more than this
  corner. The actual impact is takes **shorter than 128 frames (2.7 ms at 48 kHz)**, inaudible; a
  hard cut remains the right trade-off.
- Why the fade band goes **inward** instead of straddling the boundary: outside coverage there
  are no snapshot samples at all (`snapshot_at` returns `None`), so beyond the boundary there can
  only be the host original. For "snapshot -> original" to produce no step, the fade must happen
  **inside** the coverage: ramp from 0 at `coverage_start` to full at `coverage_start + start`,
  and from `coverage_end - END` down to 0 at `coverage_end`. Outside the boundary is always
  (1, 0), pure original: this is exactly "do not claim coverage we did not record".
- B4: both sides of a hole fade. The exit of a hole (`hole.end`) used to have a ramp but the
  entry (`hole.start`) did not, so "processed -> host original" was a hard cut at the beginning of
  the hole. A hole in the middle of material has full-level music on both sides, and that cut is
  the user's "random click in the middle of playback". The entry ramp lies **before** the hole,
  because outside coverage there are no snapshot samples and only host original can exist: pure
  processed result at `hole.start - end`, falling to pure original at `hole.start`.
- T-A1-3: hole width decides the ramps. A wide hole (>= 2 fade bands) gets one ramp per side with
  a stable section in the middle, the right shape for "stop, then start again". A **narrow** hole
  (2 frames to 2 bands) must **not** use two independent ramps: the exit ramp has not reached full
  yet when the entry ramp already starts falling, and the two stack into a deep valley inside the
  hole; a 1~5 ms recording hole would then become louder than a hard cut (the user's "random
  click"). Such holes use one U-shaped equal-power curve across the whole hole (processed ->
  original -> processed), continuous throughout. Holes of 1 frame or less are not faded: the step
  between two samples is inaudible, and two multiplications would create a dibit at the block edge.
- T1: "does this frame really belong to us": an uncovered range returns the host original at once.
  The three sources of uncovered frames (start-up window bridge, gap holes, loop-wrap tailoring)
  never carry audible content. The snapshot has zeros there (defensive clearing), which the old
  contract would output as "recorded silence", so the user heard "music disappears, silence, hard
  start", that click. **Empty `covered` = whole coverage** (old semantics): the ARA path changes
  not at all, and old sidecars and test fixtures stay as they were.
- A leftover `let global = sample + offset` that was computed but never read was removed: the
  frame number comes from `snapshot_frame(offset)` (coverage table and snapshot both in the
  **snapshot frame domain**); computing a raw frame number again would only suggest a second
  coordinate system.
- When there is no snapshot sample, the input must be returned **directly** instead of "use the
  input as `current` and mix": the two equal-power gains do not sum to 1 (sqrt(2) at the
  midpoint). If this frame had no snapshot sample, `current` would fall back to the input and
  `old*a + old*b = old*(a+b)` would amplify the host original 1.41 times at the midpoint of the
  transition band. Linear mixing has no such trap (a+b == 1), so this is the one place that had
  to change together with the move to equal power.
- B0: the coverage reading scans outside the mix loop. "Which frame belongs to the snapshot" is
  judged per **frame** by `is_covered`, independent of channel; inside the inner loop the same
  decision would be made once per channel and only half the frames would be counted (`uncovered`
  would double or halve).
- No snapshot: the whole block is host original, and there is no "coverage edge" (every frame is
  uncovered). The peak must also be reported here: this branch used to leave `input_peak` at
  `None`, so `[click]` lines always printed `input_peak=n/a`, while "the whole block is not ours"
  is exactly when one needs to know whether the host had signal: signal means we replaced it (a
  real problem), no signal means it was silent anyway (a false positive). Without this half of
  the reading, `ratio` could only be judged relatively.
- Past-end accounting is the same as in `copy_block_at`: `layered` is always true for bound
  instances (see `capture_stage`), and past-end frames fall back to the host input instead of
  zero, but the reading must still record "this block ran past the end of the published
  snapshot", or the tail of the take would vanish from the readings entirely.

## Edge constants

- `COVERAGE_EDGE_FADE_FRAMES`: both sides of these boundaries are **uncorrelated** signals, the
  content rendered by this plugin on one side and the host original (the stretch we did not
  record) on the other. A 1.3 ms linear mix of two uncorrelated signals is not a fade but an
  energy dip (-3.9 dB at the linear midpoint), heard as a click; hence 64 frames became 960 (20 ms
  at 48 kHz). Why only the start edge was widened before: the reasoning was "beyond the end edge
  there is the host original, and the host usually has its own fade-out". That holds only at the
  **end** of a clip; a coverage hole in the **middle** of material has full-level music on both
  sides with a boundary of only 1.3 ms, and that is one share of the user's "random click in the
  middle of playback". Why this does not hide position errors under a bigger blur: the boundary
  position comes from the **coverage fact** (was this frame recorded or not), not from guessing;
  the blur hides no error, it only keeps real signal switches from appearing as steps.
- `COVERAGE_START_FADE_FRAMES`: same width as the end edge because both are the same switch
  "host original -> processed result". It stays a separate constant because the start edge is
  also clamped by the snapshot length (see `start_edge` in `edge_gain`).
- `SHORT_SNAPSHOT_FRAMES`: 128 frames are 2.7 ms at 48 kHz, shorter than any audible phrase, so
  such snapshots can only come from test fixtures or clips trimmed to dozens of frames. A 20 ms
  fade on them would attenuate the whole content into a ramp and break the more valuable contract
  "the recorded stretch is replaced, the rest stays host original".
