# hnsep_dsp.rs

Source: `backend/hifishifter-kernel/src/hnsep_dsp.rs`

Spectral-domain front end of harmonic/noise separation (HNSEP): STFT → mask → ISTFT.

## Contents

- `separate`: the full pipeline. It runs a centered STFT on the waveform, hands it to
  `predict_mask` to get a complex mask, multiplies the mask back into the spectrum and runs the
  ISTFT, returning the harmonic component (noise = original signal − harmonic).
- `periodic_hann`: periodic Hann window (`0.5(1 - cos(2πn/N))`).
- Frame-count alignment: pads the frame count to a multiple of `SEGMENT_FRAMES` (a network
  requirement).

## Why this module exists

The HNSEP model used by the original implementation is the "waveform-domain" version: the ONNX
graph contains the STFT, the encoder, 24 LSTMs, the decoder and the ISTFT, and its inputs and
outputs are waveforms `[1, N]`. That model gains almost nothing on a GPU (measured CoreML only
1.02 to 1.04x), because:

1. The LSTM is a serial recurrent structure with per-frame dependency, which a GPU cannot
   parallelize.
2. The STFT/ISTFT sit inside the graph (implemented with ConvTranspose), so the operators are
   either unsupported by the EP and fall back to CPU, or they cut the graph into many fragments
   and kernel launch overhead eats the gain.

With the mask-only model the ONNX contains only the mask network (pure convolution + LSTM) and
STFT/ISTFT are back on the Rust side. This matches OpenUtau (its `Hnsep.cs` likewise keeps the
STFT on the host and only the network in ONNX), so the GPU has dense operators to accelerate.

## Relationship to other modules

- Called by `crate::hnsep_onnx`, which owns the session, caches and tensor assembly; this module
  does only DSP.
- Independent from `crate::rd_tension`: the two are separate STFTs with different hop / window /
  padding conventions (HNSEP uses hop 512 + zero padding + periodic Hann; Rd tension uses hop
  256 + reflect padding + periodic Hann). They deliberately do not share code, so parameter
  drift cannot break each one's alignment with its reference implementation.

## Provenance

Ported from OpenUtau 0.1.571-beta (MIT) `OpenUtau.Core/Analysis/Hnsep.cs`: `Separate`,
`FrameScratch` and `PeriodicHann` (`Hnsep.cs:74-188`).

## Maintenance notes

- The windowing and padding convention is a numeric contract: zero padding (not reflect) +
  centering (`n_fft/2`) + periodic Hann together decide consistency with the original
  waveform-domain model. Changing any of them changes the separation result.
- The ISTFT normalizes by the window power sum; where `wsum` is too small the output is 0 (not
  the original value), as in the reference.

## `align_frames`

Line for line the reference (`Hnsep.cs:106-113`):

```text
seg    = SEGMENT_FRAMES * hop
t1     = T + hop
tPad   = seg * ceil(t1 / seg) - t1
left   = tPad / 2 / hop * hop        // aligned to a multiple of hop
length = T + tPad
frames = 1 + length / hop            // => frames is a multiple of SEGMENT_FRAMES
```

## `istft_with_mask`

The frequency axis fills only `bins` points, and negative frequencies are filled explicitly by
conjugate symmetry: rustfft's complex inverse transform does not derive them by itself, and
omitting them would halve every frequency component (see the same note in
`rd_tension::istft`).
