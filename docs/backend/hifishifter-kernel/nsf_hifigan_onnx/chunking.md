# nsf_hifigan_onnx/chunking.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/chunking.rs`

Frame-level chunked inference: env knobs, overlap-add assembly and tail alignment.

## `CHUNK_MAX_FRAMES_DEFAULT`

512 frames (about 5.9 s @ hop=512, sr=44100). The value affects both cold render throughput and
the amount re-rendered after an edit. Measured (60 s clip, CoreML, after prewarm, with curves
hashed per chunk interval, see `compute_param_hash`):

| chunk size | cold render | after editing 1 s of tension |
| --- | --- | --- |
| 4096 frames (47.6 s) | 36.9 ms | 996.6 ms |
| **512 frames (5.9 s)** | **36.3 ms** | **283.8 ms** |
| 256 frames (2.97 s) | 36.9 ms | 3156.6 ms |

The cold render at 512 equals 4096 (within noise) while edit latency drops to about 1/3.5.
Going lower (256) degrades sharply: too many chunks, the fixed per-chunk cost and the share of
residual chunks rise and eat the gain. So 512 is the measured sweet spot.

The output changes (invalidated by version): the chunk size decides the chunk positions and thus
the waveform. The measured difference is purely phase/time-shift: magnitude-spectrum cosine
similarity 1.000000, per-chunk RMS ratio 1.002-1.008, residual after best time-shift alignment
0.25 of the original RMS; timbre and energy are unchanged but PCM differs sample by sample.
`RENDER_PIPELINE_VERSION` was bumped (v6) so the disk cache is invalidated as a whole.

HNSEP is unrelated: it contains a bidirectional LSTM whose backward state depends on the whole
sequence, so it stays whole-sequence inference. This constant applies to HiFiGAN only.

## `CHUNK_OVERLAP_FRAMES_DEFAULT`

32 frames (about 0.37 s @ hop=512, sr=44100). The model's time-axis semantics are global (f0
source excitation is generated from accumulated phase, see the note on `run_model_batch`), so
slicing per chunk inevitably leaves phase/transient discontinuities at chunk boundaries. That is
inherent to chunked inference and cannot be removed, so it must be buried: neighbors overlap and
are cross-faded in the overlap region, with the seam in the middle of the fade zone.

The old implementation overwrote with `copy_from_slice` (neither overlap nor fade), giving a hard
seam every `512 * 512 / 44100 ~ 5.945 s`: exactly the "noise about every 6 s". A 0.37 s fade is
enough to turn the interference from the phase difference into an inaudible slow transition and
adds only `32 / 512 ~ 6%` inference. Too small a value (such as 8 frames) squeezes the
interference into a very short window and still sounds like a wobble. Override with
`HIFISHIFTER_ONNX_OVERLAP_FRAMES`; 0 returns to the old hard concatenation (for A/B and
fallback).

## `infer_pitch_edit_chunked_optimized`

Differences from the old second-level chunking: the mel is extracted once and sliced by frame
(not extracted per chunk), frame-level `chunk_max_frames()` is used, neighbors overlap by
`chunk_overlap_frames()` frames with an equal-power cross-fade, and a chunk-level cache callback
re-renders only dirty chunks when parameters change.

Why fading and not "make the jump smaller": the time-axis semantics are global, so per-chunk
slicing necessarily leaves discontinuities at boundaries; this is inherent and can only be
buried. The old direct overwrite gave a hard seam every about 5.945 s. With
`chunk_overlap_frames() == 0` it degrades to the old overwrite (sample-exact) for A/B and
fallback. The output changes: the overlap changes the chunk start grid and thus the PCM, so
`RENDER_PIPELINE_VERSION` was bumped (v9) to invalidate the disk cache as a whole.

The cache holds raw chunk output (unwindowed): the cross-fade happens at assembly, so cache
semantics are decoupled from the overlap length. The chunk start grid still depends on it, so
`cache_identity()` mixes it in, otherwise old and new grids would share keys. Hit waveforms are
read-only during assembly, so the callback hands out an `Arc` and the caller's cache shares one
body with the assembler (the hit path costs only a reference count).

Why the time window goes to the callbacks in seconds (a real bug existed): mel frame indices are
model-domain (`hop`/`model_sr`, 512/44100 here) while the caller's cache keys and curve slices
use output-sample-rate frame numbers. A caller converting with `mel_start * 512` itself would add
a model-domain offset to an output-domain start. The two are equal only at 44100 output and
misalign by `sr/44100` (about 8%) at common device rates such as 48000, so the tail of a chunk is
rendered but outside its own hash window and editing there hits a stale chunk. The window is
therefore computed in seconds by this function (the only place knowing `hop`, `model_sr` and
`start_sec`), and callers only do `seconds * output rate`, ruling out unit confusion.
