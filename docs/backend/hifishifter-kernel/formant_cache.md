# formant_cache.rs

Source: `backend/hifishifter-kernel/src/formant_cache.rs`

Cache of formant-morphed audio, the rebuild generation table, and the source formant analysis
cache used for frontend visualization.

## `FormantCacheKey`

### `channel_mode`

Channel mode (0..=4, aligned with REAPER CHANMODE): the formant input is the conditioned stereo
segment, so after a mode change the input content differs for the same clip and the key must
expire with it.

### `preconditioned`

Whether the input has been **channel-conditioned** (`condition_take_channels`). The offline domain
(mixdown / render_single_clip) conditions **before** formant, while the real-time domain
(build_snapshot / precompute) feeds **raw** stereo and applies the mode only when the mixer samples
frame by frame. `apply_formant_morph_interleaved` is not channel-wise consistent (channel average,
process, then add the wet - dry difference back to each channel), so under MonoLeft/MonoRight the
outputs of the two domains **really differ**; yet `channel_mode` is the same value on both sides
and cannot tell the domains apart. Without a discriminator the side that computes first poisons
the other, producing "export != preview" depending on who computed first.

### `tiled_wrap`

Buffer-domain discriminator: `false` is the real-time domain (whole file in natural order /
non-Loop window slice, direction optionally pre-reversed through `reversed`); `true` is the
offline wrap-tiled domain (the segment that mixdown / render_single_clip first tile by whole-file
`floor_mod` and then process).

The two domains see different input for the same clip (real-time `[0, D]` in natural order versus
offline content wrapped from the anchor, with length equal to what the clip consumes), so they must
never share a cache entry. Otherwise the side that computes first poisons the other: offline export
would get unwrapped whole-file audio, or real-time would swap in tiled content as the whole file,
and the output would be wrong.

## `forget_formant_rebuild_generations`

Why the whole table must not be cleared: this table is **process-wide**, and one process can have
several projects open at once (multiple ARA documents). Clearing the whole table would erase the
live generations of a project still being edited; background rebuilds of those clips would then
think their generation expired and give up silently, which shows as "waveform / formants no longer
update in the other project". Clearing by id is the action consistent with "this document holds
these clips".

## `clear_formant_rebuild_generations`

The table is indexed by `clip_id` and only grows: an entry is overwritten only when that clip is
rebuilt again. After a project switch the old clip_ids never appear again, so the entries stay
forever. Each is tiny, but with frequent project imports the growth is unbounded.

## Analysis cache eviction (`get_or_compute_formant_analysis`)

Why evict one entry instead of `clear`: clearing the whole table at capacity would make the
(CAP+1)th clip's analysis throw away all CAP earlier results, and in a large project the cache hit
rate of the formant visualization would periodically drop to zero and recompute (every entry is a
full decode + LPC). A HashMap has no insertion order, so evicting an arbitrary key is enough to
stay bounded without mass invalidation; which one is evicted makes no real difference to the hit
rate (there is no access order to follow).

## `analyze_clip_formants_from_interleaved`

Why it is extracted: this is the independent implementation of the **slice / reverse pre-flip /
channel average** steps of `get_or_compute_formant_analysis`, independent of where the decode came
from: the standalone app decodes the user's media file, while the ARA plugin decodes the analysis
copy it materialized itself (see `kernel::editor::host_pcm::materialize`). The three must be
identical word for word, or the same clip would show different formant positions in the app and in
the plugin.

## `compute_formant_cache_entry_for_clip`

Consume-window model (identical to the build_snapshot real-time branch and offline rendering):
forward `win = [ss, ss + len*r)`; reversed `win = [se - len*r, se)`. The slice clamps to the media,
while the cache key uses the **unclamped** window values, pairing byte for byte with the snapshot
lookup key. Previously the precompute key tail took the raw `se` while the snapshot key tail took
a derived value, so for a forward clip with a stale window the two keys never matched: the
precompute was wasted and the state flickered.

Loop (looping source): consistent with the real-time Formant branch of build_snapshot. The
processed object is the **natural-order** PCM of the whole file (direction is expressed by the mix
stage's anchor wrap, not pre-reversed), and the cache key is `[0, file duration]`. Non-Loop keeps
window slicing + pre-reversal. This function used to be Loop-unaware: for a Loop clip it still
sliced the window and reversed it as a whole, and the produced key `([start, end], reversed)` could
never be hit by the snapshot lookup key `([0, D], false)`. That wasted one full formant computation
and also falsely reported a rebuilding / failed state to the frontend.

## `get_cached_formant_audio`

Why it exists: snapshot rebuilds (`audio_engine/snapshot.rs`) run in full for every completed
clip, and in Loop mode the input fed to `get_or_compute_formant_audio` is a copy of the **whole
file**; on a hit that copy is pure waste. Peeking at the cache by known shape first, a hit avoids
materializing the input entirely; the shape guard matches `get_or_compute` (a mismatch counts as a
miss).
