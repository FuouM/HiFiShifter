# render_key.rs

Source: `backend/hifishifter-kernel/src/render_key.rs`

The single place where whole-clip render keys are built.

## Why a separate module

The keys of the render cache (in-memory `RenderedClipCache` and on-disk `render_cache`) must come
from one definition of the inputs. Any parameter drift makes the written key differ from the
queried key: at best the cache misses forever, at worst a different set of parameters hits the
entry (audio rendered for other parameters is returned as this result).

This definition used to live only in a private function of `commands/playback.rs`. It was lifted
into its own module so that **new consumers such as export can compute exactly the same key as the
preview** instead of each writing their own. This is a precondition for export reusing the render
cache.

## Contract

- The key has three parts: the clip itself (source identity, time and source window, rate,
  reverse, loop, channels, formant, take), the root track's parameter state (pitch curve slice,
  extra curves and parameters, frame period), and the renderer id, sample rate, Compose switch
  and scale signature supplied by the caller. Afterwards
  `crate::synth_clip_cache::compute_rendered_clip_hash` mixes in the **pipeline fingerprint** and
  the stretch settings.
- "Does this clip take part in rendering" is answered in one place by `resolve_render_material`
  (muted / no source / no processor rendering needed means it does not). It is also the natural
  gate for "can the cache be reused".

## Note for future export reuse

The key contains **no "processing window" information**: the export range, the window
quantisation of loop tiling and the alignment of leading silence are not in the key. So "same
key" only says the **inputs are the same**. A consumer must also ensure itself that "the audio I
process equals the audio stored in the cache" (the cache stores the whole clip, starting at clip
local frame 0, including leading silence), otherwise it is still misused. This is the part of the
export-reuse design that is easiest to forget.

## `test_locks`

Why the shared lock exists: the render key mixes in the runtime stretch settings, a
**process-level global** (`time_stretch::current_runtime_stretch_settings`), and `cargo test`
runs multi-threaded by default. When a test that reads the global to compute keys runs
concurrently with a test that changes it, the two key computations inside one test can straddle a
change of the global, producing intermittent failures unrelated to the code (measured: 1 failure
in 5 runs).

Convention: every test that **computes render keys** holds the read lock (concurrent); the only
test that rewrites the global holds the write lock. New key-computing tests (such as the export
reuse round-trip test in `audio::mixdown`) must also hold the read lock, otherwise they fail
intermittently in the same way, with a failure message that points at the code under test and is
very hard to trace.
