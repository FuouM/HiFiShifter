# mixdown/options.rs

Source: `backend/hifishifter-kernel/src/mixdown/options.rs`

## No quality tiers

`MixdownOptions` has no preview/export quality switch. An earlier `quality_preset` field was
never read and was removed. Adding tiers first requires defining what they differ in (for
example stretch algorithm/quality, analysis window). That directly affects the output, and the
stretch algorithm also decides time alignment: preview and export using different algorithms
would misalign, so the algorithm cannot simply be switched per tier. Any such change needs an
A/B listening check on real material.

## `MixdownOptions::progress`

Overall progress of `render_mixdown_to_file` is the mix phase `[0, 0.92]` plus the encode phase
`(0.92, 1.0]`. Throttling (>= 50 ms) and monotonicity are guaranteed internally, so callers
need not limit the rate. Called directly, `render_mixdown_interleaved` reports the mix ratio
(`0.0..=1.0`, no encoding) and does not throttle; production paths go through
`render_mixdown_to_file`.

A separate channel is used instead of `renderer::progress` because that is a process-wide
`OnceLock` singleton: running concurrently with a background render pass would contaminate
counters and callbacks, and export runs under `spawn_blocking` and must be isolated from it.

## `MixdownOptions::cache_stats`

The export command reports "reused N clips" to the user and logs from it (same measure as the
background pre-render's `ClipOutcome::DiskHit`). Tests observe reuse directly through it, which
is more reliable than rewriting cache contents and watching the output change (that depends on
key stability across moments).

## `ProgressCallback`

A newtype rather than a bare `Arc<dyn Fn>`: `MixdownOptions` derives `Debug` and `Arc<dyn Fn>`
does not implement it, so embedding it would make the whole struct lose `Debug` (call sites
print it with `{:?}`). Wrapping it and hand-writing `Debug` (placeholder only) keeps the derive
for the other fields.
