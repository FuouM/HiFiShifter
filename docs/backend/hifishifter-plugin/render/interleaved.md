# interleaved.rs

Source: `backend/hifishifter-plugin/src/render/interleaved.rs`

Document-level cache of source windows: when N renderers render the same range of one source
concurrently, that range exists only once.

## Why it must exist

The kernel mixer wants interleaved PCM (`MixdownPcm.samples`), while the authorized source is
a planar view (`SourcePcm.planes`). The old implementation copied the **whole source** from
the planar view on every render, so `source_bytes` in `render/input.rs` equaled the whole
source instead of the span of this render. REAPER creates one instance per playback region:
52 items on one track are 52 instances each copying 112 MiB at once, 5.7 GiB in total, while
the process's explicit PCM budget caps at 4 GiB. The user-visible
`render PCM budget exceeded: required=117593088 used=4246063160 limit=4294967296` is exactly
this bill, and it is a **permanent failure**: the span does not change, so retries fail the
same way.

## Why a "window" and not the "whole source"

Only the source window is ever consumed: a 0.3 s region needs `frames*2*4 ≈ 115 KB`, while the
old shape paid 112 MiB, about 1000 times more. The kernel side now takes sources by window
(`MixdownPcm` carries `origin_frame`/`total_frames`); this module makes "the same window is
copied once across instances" true.

There is still **one cache entry per source** (not per window). The entry records which range
it covers; a later request it covers shares the `Arc`, otherwise the entry is rebuilt for the
new window and replaced. So:

- steady state (the same project window re-rendered repeatedly): one build, everything else
  is `Arc::clone`;
- playhead moves / render window changes: one rebuild per round, and the old entry is released
  on replacement, so entries do not pile up per window;
- a looping source needs the whole media: the window is the whole media, behaving exactly like
  before windowing.

## Why it lives in the document, not in `SourcePcm`

`SourcePcm` is `hifishifter_capture::CapturePcm`, shared with the capture runtime; putting a
render-side derived view into it would pollute the other path. The document is the authority
on "which sources this project has", so it is the natural owner of the cache.

## Accounting

Each window holds a `Reservation` with its entry: charged once when it first appears, returned
when the entry is replaced or the document closes. So "source x document x window" is counted
once, not "source x instance x every render".

## `InterleavedSource::total_frames`

`total_frames` is the total frame count of the media, **not** of the window. `mixdown.rs`
derives `total_sec` and the loop-wrap modulus from it. After windowing, "how long is the
buffer" only answers "how much was fetched this time"; the media length is a different
quantity, and confusing them would make a 0.3 s window treat a 332 s source as 0.3 s long.

## `InterleavedSource::covers`

The entry is judged by version + stamp + geometry, not sample by sample. The `version`
contract is "the host always notifies when content changes"; the stamp catches "changed in
place without notification"; geometry is the other side of the same generation. A per-sample
comparison would turn every render into an O(n) scan, while the point of a hit is "nothing to
do".

Coverage is part of "usable" too: after windowing the entry may be shorter than the request
(last round needed 0.3 s, this round needs 2 s). A shorter entry is rebuilt; a longer one is
shared as before, and the extra part is neither read nor billed.

## `InterleavedCache::view`

A build is a window-sized copy. Inside the lock, every concurrent second renderer would queue
behind it, and the 52 instances are awake at the same time anyway. Building outside the lock
with "first arrival wins" under the lock costs an occasional extra copy (dropped at once, the
reservation returned) and buys **zero serialization**. With "concurrency = instance count"
that trade is the only correct one.
