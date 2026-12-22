# flac.rs

Source: `backend/hifishifter-kernel/src/encode/flac.rs`

FLAC encoder (rusty_flac 0.1.3, pure Rust, Apache-2.0).

rusty_flac's `Encoder::finish(self)` returns the complete FLAC stream in one go (there is no
streaming write-to-disk API yet), so like MP3 it uses the "buffer in memory, write after finish"
strategy. The memory peak is about the finished file size plus all i32 quantized planes cached
inside the encoder (about 4 bytes per sample per channel).

The FLAC sample-rate table is complete (up to 2^20 Hz), so no MP3-style tier constraint is needed.

Quantization is done by hand through `super::quantize` (optional TPDF dither) before
`push_interleaved`, so the quantization semantics are exactly the same as the WAV integer output.
