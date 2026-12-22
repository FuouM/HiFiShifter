# crossfade.rs

Source: `backend/hifishifter-plugin/src/render/crossfade.rs`

Equal-power transition between two signals.

## Why a separate module

"Fade A into B" has **two** uses in the plugin, and each used to be written separately:

- `snapshot.rs::edge_gain`: the snapshot coverage boundary (content we computed vs. the
  host's original sound);
- `extension.rs::apply_output_declick`: the output source seam (Raw vs. Processed).

Both claimed "equal power", but only the first really used `cos`/`sin`; the second was the
linear `old*(1-t) + current*t`. For two **uncorrelated** signals, a linear blend has only
-6 dB of amplitude at the midpoint. That is not a fade but an audible energy dip (the user
described it as a click). Keeping the math in one function removes the drift of "comment says
equal power, code does linear".

## `equal_power`

cos/sin and `sqrt` are equivalent in shape (`sqrt(1-t²)` and `cos(t·π/2)`), but cos/sin have
a **continuous derivative** at both ends: the old signal's falling slope at the start and the
new signal's rising slope at the end are both 0, so the seam has no kink (a kink is a slight
pop to the ear). For the same reason a pure fade-in (old signal constantly 0) is also correct
with it: `sin(t·π/2)` is a monotonic ramp that is flat at both ends.

## `the_midpoint_keeps_the_power_of_two_uncorrelated_signals`

A linear blend at the midpoint is `0.5+0.5`; the powers of two uncorrelated signals add as
`0.25+0.25 = 0.5`, i.e. -3 dB in power (the -6 dB amplitude midpoint). Equal power gives
`0.5+0.5 = 1.0`, i.e. 0 dB. The audible difference is "a dip" versus "no dip".
