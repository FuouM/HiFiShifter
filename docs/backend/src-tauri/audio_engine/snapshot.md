# snapshot.rs

Source: `backend/src-tauri/src/audio_engine/snapshot.rs`

Builds the standalone app's in-memory playback snapshot (`EngineSnapshot`) from the timeline,
schedules external stretch jobs, and looks up rendered-clip caches. Test fixtures use the system
private temp directory to stay cross-platform.

## `schedule_stretch_jobs` dedup

The result of the in-flight dedup was once bound to `_should_enqueue` and **never read**, so
dedup was a no-op: every clip re-enqueued the same stretch job on every `UpdateTimeline`, and the
single stretch worker ran SoundTouch/Signalsmith over the same buffer repeatedly. The `_` prefix
hides it from `unused_variables`; the guard is
`schedule_stretch_jobs_enqueues_each_key_only_once`. The same pattern is written correctly at
`should_enqueue` in `resource_manager.rs`.

Lock poison is tolerated per the repo convention (`into_inner`) instead of degrading to "do not
enqueue": the dedup set holds no user code, so poisoning cannot happen here, and if it did the
clip must not silently degrade to varispeed playback.

The scheduling predicate is the same as build_snapshot's swap-in decision
(`processor_should_handle_stretch`). When the processor stretches internally (Mel Stretch /
HiFiGAN effects) no external job is scheduled; otherwise CPU is wasted and producer and consumer
drift. With Compose off, breath effects once showed "stretch scheduled but the snapshot does not
use it, the engine plays varispeed at the source rate".

## `build_snapshot`: gain

The snapshot stores the gain pre-multiplied per scope: AppOwned = item x take x track,
HostOwned = 1.0 (the host already applied all three layers). Negative values are inversion.

Why 0 is kept: drag preview must be able to raise a 0-gain clip; the mix hot path `continue`s on
`g == 0` and computes no extra samples. If dropped here, the preview frame would have no
`EngineClip` to override.

## `build_snapshot`: Loop

Modulo wrap over the **whole media file** (aligned with REAPER Loop source):

- forward `src(t) = floor_mod(source_start + t*rate, D)`
- backward `src(t) = floor_mod(source_end - t*rate, D)`

The anchor is taken on the entering side so that the visible content stays continuous at the
moment Loop is enabled; negative / out-of-range anchors (Clips extended to the left) wrap
correctly through `floor_mod`. Buffers swapped in by the stretch / Formant branches cover the
whole file (or its stretched version); the anchor rescales to the buffer domain and the wrap
semantics are unchanged. The exclusive end of the reversed anchor is clamped to the media
duration, as in offline render (`min(end, D)` in mixdown / `render_single_clip`), so an
abnormally out-of-range `source_end` cannot map the anchor to a wrong wrap phase.

Non-Loop: a consumption window with no intersection with the media domain (entirely below or
above) is pure silence and is skipped explicitly; the bounds function would force an empty window
into a one-frame "audible" slice, giving phantom samples for an all-silent Clip.

## `build_snapshot`: Formant cache lookup

The cache is peeked before materializing the input: this function is rebuilt in full for every
completed clip (200 ms throttle), and in Loop mode the slice is the **whole file** (a 3-minute
song is about 63 MB, 1 hour about 1.27 GB), while the copy is only consumed on a cache miss. The
cache is peeked with the known shape (frames = window frames, sample rate = out_rate), and on a
hit `clip_pcm` is not materialized at all (review round 5, P2-2). Shape consistency follows the
defence in `get_or_compute_formant_audio`: a mismatching shape is treated as a miss and
recomputed.

The key uses the same source as the precompute (`compute_formant_cache_entry_for_clip`, clip
metadata first) so the wav-header duration and the decoded-frame duration cannot straddle a 1 ms
quantization boundary, which would make the precompute never hit and the state flicker.

This domain feeds **raw** stereo (the channel mode is applied per frame at mix time), while the
offline domain is conditioned input: outputs differ under MonoLeft/MonoRight while mode is equal
on both sides, so the two must be isolated by the `preconditioned` flag.

## `build_snapshot`: root track lookup

`root_track_id` is computed early from a prebuilt table, not `timeline.resolve_root_track_id(...)`:
the latter walks the parent chain every time, allocating a `String` per hop and linearly scanning
`tracks`, and this function runs per clip and is itself called once per rendered clip by
`handle_rendered_clips_changed`, so the cost multiplies. The table is equivalent to the per-call
version (including "unknown id returns itself"), pinned by
`hifishifter-kernel/tests/root_track_map.rs`.

## `build_snapshot`: dynamics curves

The dynamics curve / baseline must be converted to **audio-path form** before the engine:
resolve the follow-original sentinel and clamp it like the denominator, otherwise per-sample
interpolation produces dropouts, gain overshoot-and-collapse and a hard jump at the end at the
drawn/undrawn boundary (all heard as clicks). See `resolve_dyn_curves_for_audio`. A non-empty
baseline uses the assembly-time clamped version; empty means analysis is not ready and the engine
falls back to gain 1.

## `build_snapshot`: seamless pad

On a miss for the current params the clip falls back to its latest successful render ("pad"), and
switches seamlessly when the new render lands. The use case is a **parameter edit during
playback**: the previous render is what is playing, so the pad means zero interruption.

During the start-wait period (pad suppression registered when `play_original` arms the transport,
see `synth_clip_cache`) the whole fallback is skipped: start behaviour is identical to a first
render and to the background pre-render switch: play when ready, freeze honestly when not (wait
in place and resume automatically), and never let the user hear the previous version's result and
then switch midway. The suppression entry is removed when the clip's current render hits (the
`else` branch), so it only covers the "not ready when armed" window.

Tension has no separate cache variant: it became a mel-domain operation inside the vocoder (see
`audio/rd_tension.rs`), so it is reflected by `RenderedClipCache` together with the
`hifigan_tension` curve (which takes part in the render-key hash and is no longer excluded by
`include_rendered_extra_curve`). Hence no separate pad source either.

With breath enabled the pad must never fall back to an old render without the separate breath
stem, or the first play would lack breath until the cache is ready on the second play. Even for
an old cache `needs_synthesis` is set to true so that the next play notices the latest hash is
unrendered. With no old version at all (probably the first edit of the clip), the original is not
used as a fallback (to avoid mixed original and processed audio); the clip waits silently until
the render for the current params is available.

## Breath stem length

The breath branch must be the **same length** as the harmonic branch. `mix.rs` reads both with
the same sample index (`rendered[idx]` and `breath_noise[idx]`); with unequal length the breath
layer **vanishes abruptly** at the out-of-range point (a single `if`, no else), making the summed
signal discontinuous, heard as a click. The export path already validates this
(`stem.len() == entry.pcm_stereo.len()` in `mixdown.rs`); the realtime path did not.

The handling is to drop the whole stem rather than truncate: truncating would make the breath
vanish at another position, equally discontinuous; dropping is a clear downgrade to "no breath
layer".

## Direction handling

Non-Loop: the Formant buffer is already pre-reversed, so direction is zeroed and the forward
traversal does the rest. Loop: the buffer keeps natural order and reversal is expressed by mix's
anchor wrap (`anchor - f`); zeroing it here would misplay a reversed loop as a forward loop from
the end of the file.
