# mp3.rs

Source: `backend/hifishifter-kernel/src/encode/mp3.rs`

MP3 encoder (rusty_mp3 1.0.0, pure Rust, Apache-2.0).

## Key constraint: buffer all frames, write after `finish()`

rusty_mp3 puts the Xing/Info header into the output queue with `push_front` only at `finish()`.
If frames were written to disk during the push phase, the Xing header could not sit at the start
of the file (the upstream source comments say this scenario needs two passes). So this
implementation buffers all MP3 frames in memory and writes them once after `finish()`.

The memory peak is about the finished file size plus the encoder's internal full-frame PCM buffer
(with the default CBR 3R1 reservoir that is the f32 PCM of all frames). Five minutes at 320 kbps is
about 115 MB of output plus about 100 MB of PCM; typical vocal projects are far smaller.

Stereo / joint stereo is decided per frame by rusty_mp3 automatically. The ID3v2 tag is written
before the audio frames (and coexists with the Xing/Info header). Sample-rate validity is hard
checked by `super::create_encoder` (MPEG Layer III tables, see `MP3_SAMPLE_RATES`).
