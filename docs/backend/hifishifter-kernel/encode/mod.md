# mod.rs

Source: `backend/hifishifter-kernel/src/encode/mod.rs`

Unified export encoding layer: WAV (hound) / MP3 (rusty_mp3) / FLAC (rusty_flac).

After `crate::mixdown` finishes the interleaved f32 mix, `create_encoder` builds the matching
`FileAudioEncoder` from the `OutputSpec`. Each implementation handles quantization (optional TPDF
dither for integer bit depths), encoding and writing to disk, and reacts to the cancel flag between
chunk pushes.

## Disk strategy

WAV is written incrementally through hound. MP3 and FLAC are buffered in memory and written once,
because of encoder constraints (the Xing/Info header of rusty_mp3, the full-output
`finish(self)` of rusty_flac). The memory peak is roughly the finished file size plus the
encoder's internal full PCM / plane buffers; see `mp3.md` and `flac.md`.
