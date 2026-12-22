# synth_clip_cache.rs

Source: `backend/hifishifter-kernel/src/synth_clip_cache.rs`

Render caches: the chunk synthesis cache key (`compute_param_hash`), the whole-clip prerender
cache (`RenderedClipCache`) and the integration with the clip render state.

Removed in the 2026-10 review: the per-segment synthesis cache (`SynthClipCache`,
`SynthClipCacheEntry`, `global_synth_clip_cache` and the `is_clip_rendered` /
`mark_clip_rendering_*` family). There was never any inserter in the whole repository, so the
"pay one full-range parameter hash plus a global-lock lookup for a key that can never hit" in
`render_with_formant` was pure waste, and the "hit takes the left channel" branch was
unreachable. The caches that actually work are the **chunk** cache in `renderer::hifigan`
(`chunk_hash`, sliced by chunk range) and `RenderedClipCache` in this file. The wrapper family
`is_clip_rendered` / `is_clip_ready` / `set_clip_rendering_state` / `mark_clip_rendering_start` /
`mark_clip_rendering_complete` / `mark_clip_rendering_failed` was removed with it: it either only
served the never-hitting per-segment cache, or had no caller left after `playback.rs`
(src-tauri) started writing through `global_clip_rendering_state()` directly.
`get_clip_rendering_state` stays (the read port used by `snapshot.rs`).

## Float parameter quantization (fix of 2026-06-30)

In `compute_rendered_clip_hash`, the formant_morph f1 / f2 / strength are no longer hashed by
raw bits. They are quantized with the same granularity as
`formant_cache.rs::make_formant_cache_key` before being mixed in:

- target_f1_hz / target_f2_hz: 0.1 Hz steps
- strength: 0.001 steps

Reason: frontend/backend JSON round trips, serde deserialization and React state rebuilds easily
make the raw bits of an f64 jitter below any precision the user can perceive. Hashing raw bits
would make `RenderedClipCache` miss again and again while the user has not touched the formant
parameters, which looked like "formant parameters frequently show abnormal cache invalidation".

## `is_hold_last_curve`

The out-of-range semantics of a curve parameter (hold-last, as in the
`renderer::chain::sample_curve_at_abs_sec` family: the gain holds wherever the curve was drawn
up to).

Why it is decided by parameter name: the hash slice only receives `(parameter name, curve)`; the
out-of-range semantics do not travel with the data. The only known exception is
`formant_shift_cents`: hifigan's `formant_shift_fn` explicitly uses FallToDefault (out of range
returns 0, the same as "empty curve", so the last value does not affect audio beyond the end).
Treating unknown parameters as hold-last is the **safe direction**: invalidating too much (one
extra re-synthesis) is never wrong, while missing an invalidation (a stale render hit) is the
most severe cache defect defined in this repository.

## `mix_hold_last_tail!`

Mixes the last value of a hold-last curve into the hash when the window passes the curve end.

Why it is needed: a hold-last curve **still acts on the audio with `curve.last()` after its
end** (`sample_curve_linear_beyond`), while the slice `curve[lo..hi]` is empty when the window
lies entirely beyond the end. The last value would never enter the hash, so changing it could
not invalidate those chunk / whole-clip caches. Stale hits do not only happen in memory caches:
the whole-clip hash feeds the **disk** render cache, and a bad entry keeps hitting after a
restart. A FallToDefault curve reads the default beyond its end and is unaffected by its last
value, so mixing is skipped to avoid needless invalidation.

## `compute_param_hash`

Inputs covered:

- `clip_id`: unique clip id
- `start_frame` / `end_frame`: frame range of the query window on the timeline
- `sr`: sample rate
- the part of the `pitch_edit` curve overlapping the window (timeline-absolute index)
- the part of the `pitch_orig` curve overlapping the window; its index origin is declared by
  `pitch_orig_origin_sec` (see below)
- `extra_curves`: vocoder-specific automation curves (AutomationCurve type)
- `extra_params`: vocoder-specific static parameters (StaticEnum type)

Why `pitch_orig_origin_sec` must be declared explicitly: `pitch_orig` has two coexisting time
conventions. `entry.pitch_orig` in the whole-clip render key is **timeline-absolute** (index 0 =
timeline 0 s), while `ctx.clip_midi` passed in by the chunked inference path is **clip-local**
(index 0 = clip start; see `build_clip_input_pitch_curve` and the localized read of
`clip_midi_at_time`). If the hash slice used absolute indices on a clip-local curve, the window
would shift forward as a whole by `clip_start_sec * 1000 / fp` points: the later the clip, the
further the "range covered by the hash" drifts from the "range the renderer actually reads".
When `clip_start >= clip length` the slice is even always empty, and re-running pitch analysis
would no longer invalidate any chunk (audio with a stale F0 would be written back to the cache as
a fresh render). The caller must therefore declare the timeline second that curve index 0
corresponds to, and this function converts the slice window accordingly; pass 0 for
timeline-absolute curves.

Any parameter change changes the hash, which invalidates the cache and triggers re-synthesis.

### `pitch_orig` slice (inside `compute_param_hash`)

`pitch_orig` (source F0 / clip_midi) is also hashed **sliced by time range**.

Why it must be included: at render time `midi_fn` falls back to `clip_midi` where `pitch_edit`
has no edit, so it participates in the vocoder input. Re-running pitch analysis changes
`pitch_orig` but **keeps** `pitch_edit` (the user's edited curve is not overwritten). Without
including it, the inference chunks of that clip would hit audio rendered with the old F0 on the
grounds that "the parameters have not changed". It is sliced rather than hashed whole, for the
same reason as `pitch_edit`: it keeps edit locality.

The slice indices must be converted back to the curve's own time convention: `start_idx` /
`end_idx` are timeline-absolute, while index 0 of `pitch_orig` is at `pitch_orig_origin_sec`
(= the clip start for a clip-local curve). The window is first shifted back to curve-local using
the origin and then clamped. Otherwise the range covered by the hash is shifted as a whole by one
clip start relative to the range the renderer reads (see the failure scenario in the function
documentation).

### `extra_curves` slice (inside `compute_param_hash`)

`extra_curves` (AutomationCurve parameters) are sorted by key for determinism and, like
`pitch_edit`, **sliced by time range**, not hashed as the whole curve.

Why slicing is mandatory (otherwise edit latency is very high): the chunked inference cache
decides equality with this hash. If the whole curve were included, **changing any part would
change the hash of all chunks at once**: editing one bar would re-infer every chunk of the clip.
Measured (30 s, 4096 frames per chunk): changing 1 second of tension invalidated all chunks. With
slicing only the chunks whose **time range intersects** are invalidated, the others keep hitting,
and edit latency is proportional to the length of the change, not the clip length.

Index conversion is exactly the same as for `pitch_edit`: the curve is sampled point by point at
`frame_period_ms`, and the point index is `absolute seconds * 1000 / frame_period_ms`. The same
conversion keeps the "curve range covered by the hash" aligned with the "curve range the renderer
reads".

Range clamping: the curve may be shorter than the clip (the user only drew the beginning) or
longer (leftovers after undo). Both ends are clamped with `.min(len)`, as for `pitch_edit`. For
an empty curve `lo == hi == 0` and only the key name is mixed in: the meaning is "this parameter
is not edited", equivalent to missing.

## `RENDER_PIPELINE_VERSION`

Any implementation change that makes "the same set of inputs produce different PCM" (vocoder
implementation, processor chain, post-processing algorithm, quantization convention, ...) must
increment this value. It is mixed into the render cache key and recorded a second time in the
disk cache file header (a mismatch discards the file). That turns "reading a result of the old
algorithm after an upgrade" into a certain invalidation instead of occasional wrong playback.

Version history:

- v2: vslib no longer bakes volume/pan into the synthesis output (the mix stage applies them
  uniformly). PCM in old caches already contained volume/pan and would stack with the new mix
  layer into a double gain, so everything had to be invalidated.
- v3: channel conditioning (take-level channel_mode) and per-channel fan-out of the synthesis
  chain. Old caches held the collapsed "take left channel -> process -> duplicate to both
  channels" result, which necessarily differs from the new semantics.
- v4: the render key gained the render inputs that had been missing (Compose switch, effective
  scale signature, source file size, the semantics that a missing breath curve is treated as
  descriptor default 1.0). These inputs previously relied only on **imperative** invalidation call
  sites; missing one call site leads to "parameters changed, still playing the previous PCM", and
  the disk cache lets such a mismatch persist across sessions. Once they are part of the key,
  correctness no longer depends on call sites remembering to invalidate.
- v5: the formant shift (`formant_shift_cents`) implementation changed from "mel-domain bin
  linear interpolation" to OpenUtau hifisampler's `PitchAdjustableMelSpectrogram` (scales FFT /
  window length by keyShift and projects with the original mel basis). The same curve value
  produces different PCM and the range grows to +-1200, so everything had to be invalidated.
- v6: the HiFiGAN chunk size changed from 4096 mel frames (about 47.6 s) to 512 frames (about
  5.9 s). Changing chunk positions changes the output waveform. Measured differences between
  chunk sizes are purely phase / time shift (magnitude spectrum cosine similarity 1.000000,
  per-chunk RMS ratio 1.002 to 1.008): timbre and energy are unchanged but the PCM differs
  sample by sample. Without invalidation, old PCM on disk would be mixed with the new chunk
  size for a long time (new and old clips in the same project with inconsistent phase bases).
- v7: fixed HNSEP **not resampling the stem back to the original sample rate** at non-44100
  output rates. It only truncated / zero-padded, so at 48000 the harmonic / noise content was
  time-compressed by 8.1% and the last 8.1% was pure silence ("out of tune / generally wrong").
  The same project rendered correctly on a 44100 device and wrongly on a 48000 device, so
  everything had to be invalidated to avoid mixing two results per device sample rate.
- v8: the fixed upper limit of the HiFiGAN batch changed the allocation order of the random
  excitation; old disk PCM must not pose as a result of this version.
- v9: overall seam fix for chunk boundaries:
  - WORLD no longer removes the mean / normalizes the peak per chunk (now global), overlaps are
    a real weighted overlap-add, the dry/wet blend weights are a centered smoothing independent
    of chunking, and the streaming synthesizer is no longer used;
  - the chunk-to-chunk stitching of the HiFiGAN main path changed from "direct overwrite" to
    equal-power crossfade with context;
  - the render key includes the **model file content digest**.
  Each of these changes the output PCM (both chunk boundary positions and waveforms), so
  everything had to be invalidated; otherwise old and new baselines would be mixed for a long
  time, which is exactly the symptom "some clips still have noise at the seams".
- v10: added `hifigan_growl` (GRWC growl), which changes the waveform in the harmonic branch;
  old caches must not be returned as results of this version.
- v11: corrected the WORLD dry/wet gate polarity. Audible frames without F0 (sibilants, breath,
  plosives) go back to the dry signal; before, they were treated as wet and handed to WORLD for
  random-phase re-synthesis (it sounded "sandy"). This changed the render result of existing
  projects, so everything had to be invalidated, otherwise PCM from the old algorithm would be
  read after the upgrade.

## `RenderedClipHashInput`

A struct rather than a long argument list: when a new render input is added, only a field has to
be added and callers fill it by name, so a misordered positional argument can never silently
produce a wrong hash. That would be the most dangerous way to break this cache's contract of
"better to invalidate than to misuse".

### `compose_enabled`

`compose_enabled` directly decides whether the processor chain runs and whether external
pre-stretch is skipped (see `pitch_editing::processor_should_handle_stretch`). The PCM produced
with it on and off is completely different, yet it never entered the key: after toggling, only
the imperative invalidation points could propagate the change.

### `scale_signature`

Signature of the effective scale (project scale + tempo-map segment scales). Child-track pitch /
formant offsets are quantized by the scale before being written into the render input
(`apply_child_pitch_offset_to_midi` consumes `scale_segments()`), and the scale used not to be in
the key at all: changing it was covered only by four imperative invalidation call sites, and
missing one would keep playing wrong pitches for a long time.

### `source_file_size`

`source_file_mtime` has one-second resolution; replacing the file with a **same-size** one within
the same second may leave mtime unchanged. `source_file_fingerprint` covers head + tail + size,
but old projects may not have it (with `None` only mtime is used). Adding the size narrows this
kind of false hit by another layer.

## `HashExclusions`

Which inputs to **exclude** when computing the render key (diagnostics only; production always
lets everything participate).

The render key is an irreversible digest, so two hashes alone cannot tell "which input changed".
But if recomputing with one item excluded does find an entry on disk, that uniquely points at that
input having drifted between two sessions. This is the only feasible attribution method for
"silent invalidation of the whole library": without it, any 1 ULP nondeterminism shows up as a
"low hit rate" that cannot be located.

`DIAGNOSTIC_CANDIDATES` excludes one item at a time, covering four kinds of input that "may change
across sessions without the user actually editing". The labels go into the log, so they keep the
same names as the fields for easy comparison.

## `compute_rendered_clip_hash`

Contract (a new render input must be added to this function at the same time): it covers clip_id,
source identity (path + mtime + content fingerprint), active take, renderer, pipeline
fingerprint, timeline frame range, output sample rate, playback rate, reverse, Loop, source
window, stretch settings, analysis frame period, pitch_edit, pitch_orig, extra curves / params,
formant morph and the render-input pitch curve. A change in any of them must produce a different
hash, otherwise a result would be wrongly reused across sessions or parameters.

## `compute_rendered_clip_hash_excluding`

The exclusion variant of `compute_rendered_clip_hash`. Its only use is miss attribution
diagnostics (see `HashExclusions`); production code always passes `HashExclusions::NONE`. It is a
parameter instead of a copied function because the most dangerous failure of the render key is
"two copies drifting apart", and a copy is guaranteed to drift.

Excluded optional inputs are simply emptied, so the downstream mixing code stays **identical to
the full path**, with no risk of "forgot a guard somewhere". That is the precondition for the
exclusion diagnostic to be trustworthy.

### Mixed-in inputs of `compute_rendered_clip_hash_excluding`

- Common volume/pan/dyn are always applied in real time at the mix stage, so changing them must
  not trigger a re-render of the underlying audio. There is no algorithm-specific branch here: no
  processor bakes them in any more (the old vslib behavior was removed).
- The nsf-hifigan **breath** is post-render processing: the preview mixes it in real time via
  `breath_noise_stereo` + `audio_engine/mix.rs`, and mixing it into the underlying hash would
  re-synthesize on every curve drag. `hifigan_tension` / `hifigan_growl` are **no longer**
  excluded: both moved into the vocoder's internal harmonic-branch processing
  (`audio/rd_tension.rs`, `audio/growl.rs`) and are part of the render flow; they must take part
  in the hash, or changing the parameter would hit an old render.
- `source_file_mtime`: same path with different content -> different mtime -> different hash ->
  the cache is invalidated automatically.
- `source_file_fingerprint` (head + tail + size): mtime has only one-second resolution, so a
  same-size replacement within the same second would produce a "false hit"; the content
  fingerprint turns such cases into certain invalidation. It is persisted with the project, so
  there is no extra I/O here; old projects without it have `None`, which can only cause extra
  misses and never a wrong hit.
- `active_take_id`: after switching the take of the same clip (undo, pad reuse, ...), the audible
  content differs even when the source path and window happen to match.
- **Model file content digest**: once the model on disk is replaced, old PCM must not keep
  hitting. Why it is computed here instead of passed in: the render key is constructed in two
  independent places (kernel `build_rendered_hash_input` and app-side
  `audio_engine/snapshot.rs`); making it an argument would require both to remember to fill it,
  which is the project's old "convention drift" problem. Deciding by `renderer_id` inside the hash
  function keeps both paths consistent automatically. Why not `cache_identity()`: it needs an ONNX
  session to be built first, but the render key must be computed on the command / snapshot path,
  where building a session synchronously is not allowed. `model_digest_cached` only reads the
  file and caches lazily (see its documentation). It only applies to renderers that **depend on
  external model files**: WORLD is statically linked into the binary and its version is covered by
  `RENDER_PIPELINE_VERSION`.
- `reversed`: forward and reverse rendering of the same source window are completely different
  (segment reversal / Loop wrap-around index direction differ). Missing it would let the reverse
  switch hit an old render directly.
- Compose switch: it decides whether the processor chain runs and whether external pre-stretch is
  skipped, so the same curves / parameters produce completely different PCM with it on and off.
  Missing it would keep hitting old renders after toggling (correct only by chance on paths that
  happen to have an imperative invalidation call site).
- Effective scale signature: child-track pitch / formant offsets enter the render input after
  scale quantization, so a scale change must produce a different hash. It used to be covered only
  by four imperative invalidation call sites; missing one meant wrong pitch for a long time.
- Stretch settings: the render output depends on the stretch mode. With HiFiGAN Mel Stretch on,
  the processor stretches internally in the mel domain; with it off, an external algorithm
  pre-stretches and rendering happens at rate=1. The breath noise stem follows the external
  algorithm too. After the user switches algorithm / switch, old caches must be invalidated,
  otherwise the render of the old algorithm keeps being returned (neither harmonics nor breath
  update).
- Analysis frame period (quantized to 0.001 ms, same convention as the pitch analysis key). Why it
  must be mixed in: the frame period is the vocoder's frame step and directly determines the
  render result. Previously it influenced this key **only** indirectly through the "curve slice
  window": when the curve length was too short to tell two periods apart (same slice boundaries),
  changing the period did not change the hash, and the cache would return audio rendered with the
  old period as the result for the new one (stale audio = cross-parameter false hit, the most
  severe class in this module's contract). The analysis cache key of `pitch_analysis` has always
  mixed in the quantized frame period (the key of the same name in `pitch_analysis/mod.rs`); the
  render key had missed it. It was found and pinned by the key sensitivity test of `render_key`.
- `pitch_orig` slice within the clip time range: the render is decided jointly by `pitch_orig` and
  `pitch_edit`. Re-analysis, switching the analysis algorithm and re-analysing the source file can
  all change `pitch_orig` while `pitch_edit` stays the same; hashing only `pitch_edit` would treat
  the new analysis as a hit of the old render (wrong pitch).
- Render-input pitch curve (clip-local timeline), so the cache key follows the render input
  directly without relying on an extra offset salt.
- `extra_curves`, **only the current time slice is hashed**, to avoid performance problems and
  bogus cache invalidation. The shared filter function keeps post-processing parameters from
  triggering a catastrophic re-render of the underlying audio. The clip-level hash feeds the disk
  render cache: a missed hold-last tail value would keep hitting after a restart, more durable than
  on the chunk cache side (see `mix_hold_last_tail!`).

## `compute_breath_noise_hash`

The breath noise stem is independent of parameters that only act on the harmonic component, so
they are explicitly excluded; when such parameters change, the noise stem is reused and one HNSEP
is saved:

- curve-level `formant_shift_cents` (gender / formant: only changes the mel of the harmonic
  branch)
- clip-level `formant_morph` (same as above)
- `hifigan_tension` (Rd tension: only reshapes the harmonic structure, the noise branch is kept
  as is)
- `hifigan_growl` (GRWC growl: also only acts on the harmonic branch)

Why tension is excluded as well: once tension moved into the vocoder it became part of the
**render key** (see `include_rendered_extra_curve`), but the noise stem itself is independent of
tension: the output of HNSEP depends only on the source audio. Not excluding it would make
"tension only" edits run an HNSEP separation for nothing. Excluding only the curves is also not
enough: clip-level morph acts only on the harmonic component too, and keeping it would make a
"morph only" edit churn the noise cache, defeating the purpose of this function.

## `BreathNoiseCacheKey`

The key uses the base hash without formant. Curve-level `formant_shift_cents` and clip-level
`formant_morph` do not participate (see `compute_breath_noise_hash`): when only formant changes,
the hash of `RenderedClipCache` does not change, but if other parameters (pitch_edit,
playback_rate, ...) change, this key changes as well.

## `BreathNoiseCache`

In the Breath path, `breath_noise_stereo` (= unity_mix - harmonic_only) is not affected by
formant (curve-level shift and clip-level morph only act on the harmonic component). When only
formant changes, the noise stem in this cache can be reused directly and the second
`render_variant` call skipped, so each clip's two HNSEP inferences become one.

## Pad suppression while waiting at playback start

A "pad" is the fallback of the snapshot to the clip's most recent old render when the render for
the current parameters has not hit (see the seamless pad in `build_snapshot`). During a parameter
edit in mid-playback, the old render is exactly what is being played, so the pad means the edit
causes zero interruption and switches seamlessly once the new render lands; that is why it exists.

But at **playback start** the pad is wrong: the user presses play expecting to hear the result of
the current parameters, and playing an old version first and switching mid-way is both surprising
and inconsistent with "the first render of a clip honestly freezes". So when `play_original` arms
the transport, it registers all clips that still need rendering for this start into this set, and
`build_snapshot` skips the pad fallback for clips in the set. Playback start then behaves
uniformly as "play as soon as ready, wait in place + auto-resume if not ready", regardless of the
background prerender switch.

Lifecycle:

1. Registration: the `play_original` start path replaces the set wholesale (the early-return
   branch of idempotent playback does not register again, so the pad semantics of mid-playback are
   not changed);
2. Release: when `build_snapshot` finds that the render for the clip's **current parameters**
   hits, it removes the clip; later mid-playback parameter edits pad as usual;
3. Clear: `handle_stop` (the playback session ends); the next start replaces the registration
   wholesale.

Ordering guarantee: registration happens **before** SeekSec / UpdateTimeline / SetPlaying are
enqueued; the engine worker processes commands in order, so the first start snapshot it builds
already takes effect.

## `invalidate_clip_all_caches`

Step 0 removes the clip's pending rendered key synchronously. This is the **only** invalidation
point of the key mapping: the snapshot's `rendered_pcm` resolution depends on "key -> cache
entry", so the key must be removed together with the clip's render invalidation, otherwise the
snapshot would hit stale PCM through the old key. (The old implementation cleared all keys at
once with `clear_pending_rendered_keys()` at the start of every render round. That made a waiting
transport treat clips that were **already rendered** as unrendered when rebuilding the snapshot
and freeze them silently again; under a render-restart storm this produced a persistent
"play -> silent freeze" flicker, seen as choppy audio and a play cursor that barely moves. Removing
on demand does not have this problem.)

Step 6: after the source file is replaced, the old inference output is no longer valid and the
chunk cache must be invalidated.

## `invalidate_clip_for_pitch_edit`

A "soft" invalidation strategy for pitch editing: it only invalidates the segment-level synthesis
cache and releases the old `pending_rendered_keys` binding.

`RenderedClipCache` must be kept:

1. The key of that cache already contains the complete render parameters (pitch_edit, renderer,
   curves, params, source / trim / rate / formant, ...). A real parameter change automatically
   produces a new hash, so old entries are naturally never hit exactly and cannot be wrongly
   reused.
2. Keeping the most recent render result allows a seamless pad before the new render completes,
   avoiding silence at the moment of playback.
3. The engine's `last_timeline` is sometimes later than the AppState timeline update (for example,
   when pitch_orig / pitch_edit are assembled asynchronously after pitch analysis completes). The
   "false invalidation" produced from it during playback must not destroy a cache that has already
   been rendered with the current parameters; otherwise the first playback would be silent for the
   whole range with the breath missing, and only the second playback would recover.

## `get_latest_rendered_pcm`

Length guard: a pad is only used in the transition scenario of "the same audio, parameters just
changed", where the frame counts must be identical. If the frame counts differ (the clip was
moved / stretched / its take was changed), that old render corresponds to the content of
**another window**; padding with it would play audio from the wrong position to the user (seen as
a brief sound from the old position after a move, followed by a switch).

Why compare `pcm_stereo.len()/2` and not the stored field `frames`: `frames` is the **declared
value** recorded at write time, and has no enforced relationship with the actual length of
`pcm_stereo`. Historically some write sites filled only one of them (the synthesis path of
`mixdown` has constructed `vec![0.0; frames*2]` and `segment.len()/2` as two different sources).
Once the two disagree, a pad let through by the declared value would be read out of bounds or cut
short by the later `rendered[idx]`, which is a discontinuity right away. The **real length** is
the only trustworthy criterion; the declared value no longer takes part in the decision.
