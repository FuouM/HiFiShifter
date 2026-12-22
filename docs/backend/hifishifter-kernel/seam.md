# seam.rs

Source: `backend/hifishifter-kernel/src/seam.rs`

Seam tools for chunked rendering: crossfade windows, weighted overlap-add, boundary tails and
sanitising of non-finite values.

## Why this module exists

All vocoders of this project infer **in chunks**: feeding a long source to the model at once would
use several GB of video memory, and changing one parameter would recompute the whole range. The
chunking itself is fine; the problem is **how chunks are joined**.

Historically each chain had its own, incomplete joining:

- WORLD (`world_vocoder.rs`) used an equal-power window but "overwrote then faded" the overlap, so
  the same span was rendered three times rather than added;
- the main HiFiGAN path (`nsf_hifigan_onnx/chunking.rs::assemble_bounded_chunks`) **overwrote with
  `copy_from_slice`**, neither overlapping nor fading;
- the HiFiGAN mel-stretch path (`infer_from_audio_and_midi_mel_stretch`) used a linear window plus
  `wsum` normalisation, the only correct implementation.

Three implementations with three behaviours made defects like "the same project sounds different
in preview / export / with different algorithms" recur. This module converges the seam handling
into **one implementation** that all three chains call.

## Why the weights are "equal-power shape + normalise by the weight sum"

There are two classic crossfade conventions that cannot both hold:

- **Power preserving** (equal-power window, **no** normalisation): `cos^2 + sin^2 = 1`. For
  **uncorrelated** signals the total power is constant, but for **in-phase** signals the sum is
  `cos + sin` in `[1, sqrt(2)]`, a **+3 dB lift** at the middle of the seam.
- **Amplitude preserving** (normalise by the weight sum): equivalent to a weighted average;
  **in-phase** signals are reconstructed **exactly** (the sum is always 1), while **anti-phase**
  signals dip.

This module takes **amplitude preserving**. The two signals of chunked rendering are **highly
correlated by construction**: they are driven by the same mel/f0 (HiFiGAN) or the same spectral
envelope (WORLD) and differ only in phase reference. Pure equal power without normalisation would
then give a **+3 dB level bump** once per chunk, and a level bump is the **same class of audible
defect** as the "noise about every 6 s" this module removes, only showing up as periodic volume
modulation instead of a click. After normalisation in-phase content is reconstructed
**sample-exactly**, and the dip for anti-phase content is a smooth change across the whole fade
region without transients.

So the window shape is equal power (`sin/cos`, spectrally cleaner than a linear triangular
window), but it **must** be used with `normalize_by_wsum`. Using `chunk_window` without
normalising would actively introduce periodic level modulation.

## `chunk_window`

Why the end points do not reach exactly 1/0: `t` is `(i + 0.5) / n` rather than `i / n`. The
former is symmetric about the midpoint, so with `fade_in == fade_out` the weights of two
neighbouring chunks sum to exactly 1 (`t` pairs with `1-t`); the latter leaves a one-sample
deviation at **both ends** of every overlap.

## `smooth_tail_then_align`

The single tail-alignment implementation of the project: the inference path of `nsf_hifigan_onnx`
and the render assembly of `commands/playback.rs` on the app side both call it. Historically the
latter used a bare `truncate` / `resize(0.0)`, cutting at a non-zero crossing, which clicked at
every clip boundary.

## `sanitize_finite_in_place`

Why this step is required: `crate::util::clamp11` uses `f32::clamp`, and `f32::clamp` returns NaN
for NaN (no panic and no sanitising). One NaN leaking into the device buffer on the real-time
output path is a full-scale pop; if the NaN is written into the PCM cache it persists for a long
time. The vocoders' STFT/ISTFT and ONNX inference both have paths that produce NaN (division by
zero, log(0), non-finite weights), so everything is sanitised **before writing out** instead of
trusting every upstream path to be finite.

## `smooth_binary_gate`

Smooths a 0/1 gate sequence in place into a fixed-length ramp gain.

Why it is needed: a gate that "zeroes / multiplies by 0" a span necessarily produces a step at the
**boundary**: at the frame where the gate jumps from 1 to 0 the signal goes from full scale to 0
instantly, which is a click whenever the gated signal has content (not true silence). This project
has at least two such gates:

- the dry/wet mix of WORLD (voiced <-> unvoiced switching);
- the hard-silence protection of time stretching (zeroing silent spans).

Why a **centred** moving average: the result of centred smoothing depends only on the gate values
within `[i - ramp/2, i + ramp/2]`, so it is a **function of position**. This is essential in
chunked rendering: the same position gets the same gain whichever chunk or call processes it.
Historically the WORLD mix used a state machine across samples (`w_prev` / `ramp_left`); called per
chunk it restarted from 0 in every chunk, so **every chunk start was force-faded in once**, once
every 6 s.

## `smooth_binary_gate_with_prefix`

Why this variant exists: the chunked renderer callers (the WORLD dry/wet gate) smooth **once per
chunk**, with chunks up to 6 s (the prefix sum is about 1.15 MB at 48 kHz). Allocating it inside the
function means a megabyte-sized alloc/free pair per chunk for long sources. Exposing the buffer as a
parameter lets the caller reuse it across chunks (as `vocode_pitch_shift_chunked` reuses `win` /
`x_f64`); one-shot callers (the silence gate of time stretching) keep using `smooth_binary_gate`,
with bit-identical behaviour.
