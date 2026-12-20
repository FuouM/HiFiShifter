# utils.rs

Source: `backend/hifishifter-kernel/src/renderer/utils.rs`

Shared renderer helpers used by `WorldRenderer` and `HiFiGanRenderer`, so the MIDI curve
interpolation is not implemented twice.

## `pitch_curve_is_renderable`

Whether a source F0 curve (`clip_midi`) can be used for vocoder inference.

Why this criterion exists instead of only checking for empty: NSF-HiFiGAN is an **F0-driven source
excitation** model: it only sounds with excitation. A non-empty but all-zero curve and an empty
curve mean **the same** to the vocoder: no usable excitation. The vocoder entry used to check only
`is_empty()`, so an all-zero curve slipped through and rendered silence (without separation) or
only the noise branch (with separation, see `chain::process_breath`).

Why "all zero" is legal input elsewhere but unusable here: real analysis can give all zeros for
material that is entirely unvoiced or pure unvoiced consonants, but such segments should pass
through unchanged anyway (the vocoder can only give silence without excitation), and returning the
unprocessed PCM is both correct and cheaper. What is truly dangerous is **a failed derivation**
disguised as all zeros (the shape you get when the project-level root-track array has been cleared
by a host edit and is sampled by absolute time). This criterion sends both to the same safe path.

## `BeyondEnd`

Value semantics after the last point of a curve. Why the enum exists: curves of the same family had
three different out-of-range behaviours in three renderers (hold-last / fall back to default / keep
the caller's default). Each historical defect comment was valid on its own, but semantic drift is
a breeding ground for bugs. With one unified sampler, "what happens to this curve out of range" is
**declared explicitly** at the call site, so a new curve cannot copy it wrong.
