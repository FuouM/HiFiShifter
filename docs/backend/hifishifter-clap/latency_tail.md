# latency_tail.rs

Source: `backend/hifishifter-clap/src/latency_tail.rs`

`clap.latency` and `clap.tail`: honest declaration of the latency and tail of this shell.

## Why they must be declared

The host uses these two extensions to decide whether to compensate latency for the plugin and how
many frames to keep feeding after playback stops. Left undeclared, some hosts treat it as "unknown"
and may leave an extra silent tail for a pass-through effect.

## Why the real value is 0 (still true after the renderer is connected)

The output path takes samples by **project position** from the published snapshot
(`copy_block_at` in `render/snapshot.rs`); it neither caches input samples nor shifts a block earlier
or later: frame n of this block corresponds to project position `position + n`. VST3's
`getLatencySamples` / `getTailSamples` return the same 0 (`vst3.rs`), so both formats give the same
compensation value.

## When this must be revisited

As soon as the output path introduces block-level buffering (read-ahead, a resampling filter bank, or
a cross-block crossfade that changes the first-frame alignment), this must change together with VST3's
`getLatencySamples`: two formats reporting different latencies make one project sound misaligned in
the two shells.

## The panic fallback value

Why the panic fallback is 0 and not `u32::MAX`: the host treats the return value as "how many samples
to compensate". `u32::MAX` is about 24 hours and would push the whole track almost infinitely far; 0
means "no compensation" and is the same fallback value as VST3's `getLatencySamples`, so both formats
reach the same conclusion for the same panic.
