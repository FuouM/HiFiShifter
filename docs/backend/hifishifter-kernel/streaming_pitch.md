# streaming_pitch.rs

Source: `backend/hifishifter-kernel/src/streaming_pitch.rs`

Streaming pitch analysis for very long material: sequential streaming decode plus fixed-length
chunk analysis. The working set depends only on the chunk length (default 30 s), not on the file
length.

## Why it exists

The straightforward implementation (decode the whole file once, then a whole-file mono signal,
then a whole-file DC-removed copy, then a whole-file FCPE mel) holds several buffers as long as
the material at the same time. For a 1 hour, 44.1 kHz stereo file the peak is about 1.9 GB and
**grows linearly with the material length**; this path is exactly where memory exploded when
importing very long audio.

The chunk parameters reuse the existing `chunk_sec` / `chunk_ctx_sec` in `pitch_config`
(including the `HIFISHIFTER_PITCH_CHUNK_SEC` / `HIFISHIFTER_PITCH_CHUNK_CTX_SEC` environment
overrides). That design was already in the repository, just never wired up.

## Why chunk boundaries produce no seams

The analysis frame grid is defined by a real-valued hop: `hop_an = analysis_rate * fp / 1000`
samples per frame (44.1 kHz + 5 ms -> 220.5). Chunk boundaries are taken at integer multiples of
`step` in **source-frame coordinates**, where `step` is the smallest number of source frames for
which `step * analysis_rate / in_rate` is an exact integer multiple of `hop_an` (44.1 kHz + 5 ms
-> 441 source frames = 2 analysis frames). Every chunk slice therefore starts exactly on the
global frame grid, and the frame ranges kept by adjacent chunks join end to end with no overlap
and no gap: the concatenation is the global frame sequence.

Each chunk additionally takes `ctx_sec` of **real** audio on both sides as context for the pitch
detector, and the context frames are cropped afterwards. The reflect padding at the chunk edge
then falls in the discarded range, and at a boundary the detector sees a real neighborhood rather
than a folded fake signal.

## Known, deliberately accepted approximations

- **DC and normalization coefficients come from the downmixed signal at the source rate** (a
  pre-scan pass that only accumulates scalars), not from the resampled signal. The two differ only
  by a global constant offset and gain: resampling is interpolation, so the mean barely changes and
  the peak can only get lower. The difference does not change the structure of pitch detection and
  causes no per-chunk steps (the coefficients are global, not computed per chunk).
- Inside a chunk, `resample_f0_linear` maps linearly over the chunk span, which has a sub-frame
  phase difference compared with resampling the whole file once. Because each chunk's **absolute**
  time position is determined by the chunk index, the error does not accumulate.
