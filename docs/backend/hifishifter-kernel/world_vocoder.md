# world_vocoder.rs

Source: `backend/hifishifter-kernel/src/world_vocoder.rs`

WORLD vocoder pitch shifting through direct FFI bindings to the statically linked WORLD library.

## Removed streaming-synthesizer FFI

`InitializeSynthesizer` / `AddParameters` / `RefreshSynthesizer` / `DestroySynthesizer` /
`IsLocked` / `Synthesis2` and `WorldSynthesizerRaw` once served the per-chunk streaming
synthesizer of `streaming_world.rs`. It had a structural flaw (overlapping pad windows make the
synthesizer timeline run backwards, see the seam notes of `vocode_pitch_shift_chunked`), had no
caller in the whole repository, and its FFI depended on hard-coded C++ field offsets and a
**guessed** opaque size (512 actually caused an ACCESS_VIOLATION). Leaving it in the code was a mine
waiting to be reused, so it was deleted after the 2026-10 review. The batch `Synthesis` is still
in use and unaffected.

## `world_f0_method`

Why the default is DIO: in the WORLD statically linked into this repository, `Harvest` returns all
zeros for any input (for the same 220 Hz sine, DIO gives 219.8 Hz and Harvest all zeros; see
`estimate_f0_hz_finds_a_sine`). An all-zero f0 makes the vocoder **silently degrade to
passthrough**: the curve looks fine in the UI while the sound does not change at all.

## `f0_gap_ms`

Why the pitch line and the estimator share this one switch: "how short a hole counts as jitter and
how long a hole means there really is no pitch" is the same perceptual question. If the two tracks
(the project pitch line and WORLD's own estimate) each had a threshold, they would fight in the gap
between the two decisions: the estimator says "this is a hole, I fill it" while the pitch line says
"there is no value here, switch back to the dry signal", and a 20 ms island of original sound would
be inserted in the middle of the shifted segment. With one shared policy both consumers have a
single answer to "what is a hole".

## `PitchFrame`

Why two absolute pitches instead of one semitone count: a semitone count only says "how much to
shift" and must be multiplied onto some **concrete** F0 to become an excitation frequency. That
concrete value used to come from WORLD's own estimator (`shifted_f0 = est * ratio`), so the output
pitch was the **estimator's absolute value** times a ratio: the pitch line only offered a
"relative" suggestion and the estimator decided the absolute pitch. If the estimator missed a
frame, that frame was not shifted; if the estimator was off by an octave, the whole segment was off
by an octave.

The project pitch line (the renderer's `clip_midi` / `pitch_edit`) is **absolute pitch** by nature:
the HiFiGAN path feeds it straight to `midi_to_hz` (`midi_fn` in `renderer/hifigan.rs`), and the
export side writes REAPER's PIT envelope as absolute values. WORLD was the only consumer that
"computed it again". So it also takes absolute values here: **excitation frequency = target
pitch**, while envelope analysis keeps using the estimator (see step 2 of `vocode_with_f0`).

## `close_pitch_gaps`

Why not leave it to the "single-frame bridge" of `clip_midi_at_time`: that only spans 1 frame
(5 ms). Holes of 2 to 3 frames are common in analysis output (a voiceless consonant sweeps by, weak
fundamental), and a 3-frame = 15 ms island of original sound inserted into a +7 melody sounds like
"a bump on every word". The hole-filling criteria match `cleanup_f0_inplace` exactly: both ends
must be voiced, hole length <= threshold, endpoints in bounds.

## `GATE_SCRATCH`

Why thread_local instead of allocating inside the function: `hand_back_unpitched_frames` is called
**per chunk** by `vocode_pitch_shift_chunked`, with a chunk length up to 6 s (the two buffers are
about 1.15 MB each at 48 kHz). Allocating each time would mean two megabyte-sized alloc/free pairs
per chunk of long material, against the discipline of reusing `win` / `x_f64` / `seg_f32` outside
the `vocode_pitch_shift_chunked` loop. WORLD synthesis always runs on the render worker thread, so
the thread_local hit is stable; the buffers grow to the largest chunk length and then stay resident
(the same order of magnitude as those loop-external buffers).

## `hand_back_unpitched_frames`

Why the criterion is the pitch line and not "does this frame have an F0" or "is this frame loud":
the only thing a vocoder can change is "periodic excitation", and "does this frame have a pitch"
already has an authoritative answer in the project: the pitch line. This place used to set up a
separate criterion (WORLD's estimator saying whether there is F0 + whether the frame energy passes
-50 dBFS), so **the dry/wet gate and the pitch shift used two different masks**: the pitch line
said "this frame is +7", the estimator said "no F0", and the gate mixed the frame back unchanged.
An **unshifted original** segment inserted in the middle of the shifted one is exactly the shape of
"pitch-shift quality gets worse at consonants". After unifying the criterion, "every stretch where
the pitch line is continuous is shifted" holds by construction, independent of the estimator.

Why no energy gate is needed any more: frames without pitch (consonants, breath, silence) should
**pass through unchanged by nature**. They cannot be moved (there is no period to scale), and
resynthesis only gives them a layer of "sandy" timbre. The energy gate once existed to "keep true
silence wet and avoid jitter", but silence passing through the dry path does nothing: unchanged is
silence.

The centered moving average (10 ms smoothing) depends only on the target weight within
`[i-fade/2, i+fade/2]`, so it is a **function of position and independent of chunking**: the same
position gets the same gain whichever chunk processes it. The old implementation used a
cross-sample state machine that restarted from 0 on every chunk call, so every chunk start was
force-faded-in once (every 6 s).

## `estimate_f0_hz`

Why this entry exists: FCPE is the preferred pitch detector of plugin / app, but it needs the ONNX
runtime. The CLAP shell deliberately does not link the inference kernel (see
`docs/host-extension-boundary.md`), so `fcpe_onnx::is_available()` is always false there and the
parameter editor would have **no original line to draw**. WORLD is statically linked
(`is_available()` always true) and good enough to draw an editable baseline, so it is wrapped into
an entry independent of the detector: whoever has PCM can get a real pitch line.

Frame grid: `frame_period_ms` matches the parameter editor (default 5 ms). The returned length is
decided by WORLD (`GetSamplesForHarvest`); callers crop / resample along the timeline.

It always uses DIO + StoneMask and not `HIFISHIFTER_WORLD_F0`: `Harvest` returns **all zeros** in
the statically linked WORLD (DIO correctly gives 220 Hz for the same PCM, see the test in the same
file). An all-zero pitch line means "no original line" in the UI, so only the empirically working
path is used.

## `vocode_one` estimator retry

Why "no voiced pitch" retries with the other estimator: the two estimators are not equally reliable
in this repository's statically linked build (see `world_f0_method`). An estimator that returns all
zeros would make `f0.iter().all(|hz| hz <= 0.0)` below hit the "no voice -> passthrough" branch:
the user fills the pitch line, still hears the original sound, and gets no error at all. Trying the
other one costs one extra estimation and gains "the curve really takes effect".

## `vocode_with_f0`

Completes CHEAPTRICK / D4C / Synthesis with the given (timestamps, estimator f0) pair.

Why it is split out: `vocode_one` now has two "estimate F0 first, then synthesize" paths (the
preferred estimator and the retry estimator). Keeping synthesis in one place guarantees both paths
produce **the same** post-processing.

Three things, three sources:

1. **Envelope and aperiodicity** (CheapTrick / D4C) use the **estimator's f0**: it describes "the
   periodic structure of this waveform" and decides the width of spectral smoothing. Frames the
   estimator missed are filled with the pitch line's value: if the pitch line says this frame is
   voiced it must not be analysed as "aperiodic" (that opens the spectral window widest, and that
   very frame becomes sibilant).
2. **Excitation pitch** (Synthesis) uses the **pitch line's target value**: whatever pitch the
   pitch line says this frame is, the output is. This makes the absolute pitch of the output depend
   only on project data and not on estimator error, matching HiFiGAN (`midi_to_hz(midi_fn(t))`) and
   the export side (the PIT envelope writes absolute values).
3. **Dry / wet** uses **whether the pitch line has a value**: see `hand_back_unpitched_frames`.

## `world_input_normalization`

Why it must be global: the old implementation removed the mean **per chunk** and normalized by
**the peak of that chunk**. Adjacent chunks then sat on different DC baselines and different gains:
each chunk boundary was a DC step plus an amplitude step, once per chunk (6 s). And `mean` is
**subtracted and never added back**, so the step was a real DC jump.

WORLD's analysis (CheapTrick / D4C) is insensitive to DC anyway; removing the mean is only numeric
pre-processing. Making it a global constant completely eliminates the inter-chunk step without
changing the processing semantics inside any single chunk.

## `vocode_pitch_shift_chunked`

`frame_at_time` is the **only entry of shift instructions**: given an absolute time it returns the
source pitch and target pitch of that frame (see `PitchFrame`). All three pitch-related decisions of
the vocoder are made by it: which period the envelope is analysed with, which note the excitation is
synthesized to, and which frames pass through unchanged. **Do not pass "how much to shift" as a
semitone count any more**: that would need to be multiplied onto some absolute F0, and the thing
that can provide that absolute value (WORLD's own estimator) is exactly what is being bypassed
here.

Seam handling (the core constraint of this function): the analysis window of each chunk is extended
outward by `overlap_len` (**analysis needs context**), but only the synthesis result of the **core
region** is **overlap-added** into the output with the equal-power window of `crate::seam`, and the
output is finally normalized by the weight sum. The core regions of adjacent chunks therefore
overlap by `overlap_len` and are crossfaded, and the seam sits in the middle of the fade region.

Why not use the streaming synthesizer: the old implementation pushed each chunk's **input with pad**
as a whole into a streaming synthesizer that advances chunk by chunk (that path has been deleted,
see the note at the FFI declarations), and the pad windows of adjacent chunks **overlap each other**
(2 x overlap in total). The timeline the synthesizer received therefore ran **backwards**, polluting
its internal phase / time state; the samples returned by `pull_samples()` no longer corresponded to
"this chunk's time position", and the output was misaligned at the seams. On top of that came
"rebuild the whole machine on fallback" (equal to a cold start per chunk), so that path never
provided the phase continuity it claimed. Now each chunk calls batch `Synthesis` independently: it
resets the random seed on every call (`matlabfunctions.cpp::randn_reseed`), so it is
**deterministic, cacheable and reproducible**; the residual phase and noise differences between
chunks are handled by the crossfade.
