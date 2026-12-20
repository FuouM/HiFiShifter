# budget.rs

Source: `backend/hifishifter-plugin-core/src/budget.rs`

Process-wide PCM budget shared by the source PCM and all retired renderer snapshots.

## Why the limit is not a fixed 512 MiB

The old constant was a probe limit from the pilot version. PCM demand is proportional to the
**material length**: a 165 s stereo clip needed 248 MB in the old implementation (two sample
rates, a working area and an interleaved copy of the source), so 512 MiB covered only about
two and a half minutes. The user-reported `render PCM budget exceeded` error was this hard
wall, and it was a **permanent failure**: the span does not change, so retrying gives the
same result.

The limit is now derived from physical memory (1/4, clamped to 512 MiB..4 GiB). The
environment variable `HIFISHIFTER_VST_PCM_BUDGET_MB` overrides it. The floor stays 512 MiB,
so it is never smaller than before.
