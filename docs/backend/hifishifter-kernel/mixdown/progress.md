# mixdown/progress.rs

Source: `backend/hifishifter-kernel/src/mixdown/progress.rs`

## `MIX_PHASE_END`

Mixing contains decoding, stretch/pitch DSP and formant processing and is by far the largest
part (pitch-edit of a long clip can take minutes); encoding is light (WAV writes
incrementally, MP3/FLAC buffer in memory), so 8% is enough to reflect the wait.

## `PROGRESS_MIN_INTERVAL`

The kernel loop has a checkpoint every 4096 frames; for 1 hour of 44.1k material that is a
dozen or so per second, which would flood IPC without throttling.

## `MixdownProgress`

Progress is counted per clip instead of "mixed output frames / total output frames". Multi-track
material overlaps heavily in time, so the per-clip accumulated frames far exceed the output
frames (4 full-length tracks accumulate 4x the total), and a frame ratio would saturate at 1.0
midway and stay there for a long time. Using "completed clips + frame ratio inside the current
clip" is naturally monotonic, unaffected by overlap, and isomorphic to the two-level formula of
`renderer::progress`. `begin_clip` is called at the start of each iteration, so a clip skipped
with `continue` is still counted.
