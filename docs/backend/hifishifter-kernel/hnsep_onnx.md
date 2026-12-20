# hnsep_onnx.rs

Source: `backend/hifishifter-kernel/src/hnsep_onnx.rs`

Session, cache and inference orchestration for harmonic/noise separation (HNSEP).

## Contents

- Model path resolution (env → `hnsep_model_dir()` → dev tree → next to the executable).
- The globally shared ORT session (the `Separator` role) and EP selection.
- A byte-bounded whole-clip separation LRU cache keyed by full content / model authority.
- `infer_harmonic_noise_mono`: resample → STFT → mask network → ISTFT → resample back.

## Model shape: spectral domain (mask-only)

This module uses the spectral-domain model: the ONNX holds only the mask network, with input
`spec [1,2,1025,T]` and output `mask [1,2,1025,T]`; STFT/ISTFT are done on the Rust side by
`crate::hnsep_dsp`.

Earlier versions used the waveform-domain model (the graph contained the STFT + 24 LSTMs +
ISTFT, with `[1,N]` input and output). It gains almost nothing on a GPU (measured CoreML 1.02
to 1.04x): the LSTM is serial and cannot be parallelized, and the STFT/ISTFT inside the graph
either are unsupported by the EP and fall back to CPU, or cut the graph into fragments. With the
DSP moved out of the graph, what remains on the GPU is a dense convolution network, which has
room to speed up (the same approach as OpenUtau's `Hnsep.cs`).

## Relationship to other modules

- `crate::hnsep_dsp`: the pure DSP implementation of STFT / mask application / ISTFT.
- `hnsep_onnx_stub.rs`: the empty implementation when the `onnx` feature is off.
- Upper-layer caller: `HiFiGanStage::process_breath` in `renderer::chain`.

## Maintenance notes

The model's sample rate / FFT parameters must match the call parameters of `hnsep_dsp`. The
separation cache key contains no curve parameters (separation depends only on the source audio);
changing the key composition would waste an inference when a parameter changes or, worse, hit
the stem of the wrong source.

## Sample-rate contract (it was violated once and caused a real bug)

The input and both stems of `infer_harmonic_noise_mono` must be at the caller's `sample_rate`.
The model works only at 44100, so the input is resampled to 44100 in between, and after
separation both h and n must be resampled back to `sample_rate`. Only truncating / zero-padding
is wrong: at 48000 the content would occupy only the first 44100/48000 = 91.87% (time compressed
by 8.1%) and the tail 8.1% would become pure silence; on top of the vocoder's own 48k to 44.1k
resampling, the harmonic envelope and the F0 time axis misalign, which sounds like "out of tune
/ wrong overall". The module header had always said "... → ISTFT → resample back" while the code
lacked that step. Regression test:
`hnsep_dsp::e2e_hnsep::stems_are_resampled_back_to_the_output_rate`.

Linear resampling is a linear operator and h and n have the same length and the same
interpolation grid, so `resample(h) + resample(n) == resample(h+n) == resample(model_audio)`,
that is, `h + n == x` also holds at non-native rates (up to float error).

## `probe_load`

Why it runs a real-shape inference: the historical implementation fed a waveform `[1, N]` and
asserted "at least 2 outputs", which is the interface of the waveform-domain model. After
switching to the mask-only model that code would fail at once if called (input name / shape
mismatch, only 1 output), showing up as the wrong conclusion "the model is broken". The
self-check must follow the production path (the `hnsep_dsp` STFT + mask network), or it proves
nothing.
