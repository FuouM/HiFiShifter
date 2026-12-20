# quantize.rs

Source: `backend/hifishifter-kernel/src/encode/quantize.rs`

f32 to integer quantization shared by WAV (i16/i24) and FLAC, with optional TPDF dither.

Scaling convention: full scale `[-1, 1] x 2^(bits-1)`, round-half-away-from-zero, with the result
clamped to `[-2^(bits-1), 2^(bits-1)-1]`. This is basically the same as the WAV 16/24 export
behavior before the refactor; the only difference is the scaling base near full scale
(`x32767` became `x32768 then clamp`), an amplitude difference of about 0.0003 dB, inaudible.
