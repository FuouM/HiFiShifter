# progress.rs

Source: `backend/hifishifter-kernel/src/renderer/progress.rs`

Render progress tracker: the progress channel shared across processors during one render pass. It
splits progress into two orthogonal sources, treated the same for all renderers:

- **clip level** (authoritative): every time the render loop completes a clip (cache hit or a new
  render stored) it calls `advance_clip`; progress = completed clips / clips in this pass;
- **in-clip** (refinement): a processor reports `local` in `[0,1]` while rendering one clip;
  progress = (completed + local) / total. NSF-HiFiGAN reports per mel chunk, WORLD per 6 s
  synthesis block.

## Channel fan-out: why in-clip progress must be folded before reporting

With true stereo (Normal/Swap with a two-channel source) the processor chain is called **once per
channel**, twice in total (see `pitch_editing::maybe_apply_pitch_edit_to_clip_segment`). The
reporting points of a processor (mel chunk / WORLD synthesis block) have a denominator that only
contains the chunks of **its own channel**; it does not know it is one of two units.

Treating this "in-unit progress" directly as "in-clip progress" makes the overall progress run
twice:

```text
True stereo (2 units), assume 2 clips in this pass:
  channel 1 local 0 -> 1  =>  progress 0%   -> 50%
  channel 2 local 0 -> 1  =>  progress 50%  -> 100%   <- a second time
  done += 1 (whole clip finished)
```

The user sees "the progress bar runs twice and only the second run counts". The fix is for the
**caller** (the layer that knows the fan-out factor) to declare "which unit of how many" with
`ClipUnitGuard`; processors call `report_unit_progress_current` instead, and this module folds the
in-unit progress into the in-clip `[0,1]`.

Why the folding formula is not in the vocoder: the vocoder cannot see the fan-out factor
(`ClipProcessContext` only has `channel_index`, no total). Writing `/ 2` in the vocoder would leak
the caller's fan-out factor, caller knowledge, into the vocoder; once a 3-unit path appears (A/B
variant comparison) it would be a second implementation that drifts.

## Monotonicity: progress only moves forward

All exits pass `gate_monotonic`: within one pass progress is **non-decreasing**. A progress
regression is purely a fault signal for the user ("rendering reaches 80% then back to 0"), and the
sources of regressions (restart after cancel, late threads of an old generation, multi-unit folding
order) are all in the backend; the frontend cannot reliably tell "a new pass" from "a regression in
the same pass". So the gate lives here, the single exit that cannot be bypassed.

## `NEG_INFINITY_BITS`

Why a literal rather than `f64::NEG_INFINITY.to_bits()`: `to_bits` is not a `const fn` on older
compilers, and a `static` initialiser needs one; the bit pattern avoids an MSRV constraint that
would serve only the initialiser.

Why the initial value is -infinity and not 0: the gate rule is "drop anything not above the
maximum already sent"; starting at 0 would **wrongly block the first report of 0.0** (0.0 is not
greater than 0.0), so the 0% event of "rendering just started" could never be sent.

## `ClipUnitGuard`

Usage shape (the loop that knows the fan-out factor):

```ignore
for channel in 0..fanout_channels {
    let _unit = ClipUnitGuard::enter(channel, fanout_channels);
    let out = processor.process(&ctx)?;   // reports inside land in this unit's time slice
    outs.push(out);
}
```

Why a guard rather than two begin/end functions: the unit scope and the `process()` call appear as
a pair in **one piece of code**, so forgetting the reset is syntactically impossible; early return
by `?` and panics (the render loop also has a `catch_unwind` backstop) both run `Drop`.

## `fold_unit_progress`

Why NaN is not handled here: a non-finite value is not a progress value and is dropped directly at
the entry of `report_unit_progress_current`. `clamp` returns NaN for NaN, so a NaN that slipped
through would still be stopped downstream by `gate_monotonic`: three layers of defence, but only
the entry layer is "semantic", the other two are backstops.

## `gate_monotonic`

Why CAS rather than "read then write": reports from multiple units / stages come from different
code paths and could interleave between a `load` and a `store`, letting a lower value overwrite the
high-water mark, after which the gate no longer works.

## `begin_pass`

Why the high-water mark is also reset: a new pass is an independent render starting from 0%. Keeping
the 100% of the previous pass would make the gate drop all progress of the new pass, leaving the
status bar at "rendering 100%" until the pass ends. A drop across passes is therefore **allowed**,
and it is also the correct feedback that "a new batch started" (the frontend has a separate `pass`
number to identify the jump, see the listener in `App.tsx`).

## `advance_clip` and clip-level reporting

`advance_clip` only advances the count and emits no event; visibility (whether the bar is lit) is
decided by the render loop's `rendering_started` gate, since an all-hit pass should not flash the
bar.

Why clip-level reports also pass the gate: the gate is the single place that records "the maximum
sent". If clip-level reports bypassed it, in-clip reports would be based on a stale low water mark,
and a unit report right after `advance_clip` would send progress **back** to the in-clip fraction,
exactly the kind of fall-back this module removes.

## `report_unit_progress_current`

Why non-finite values are dropped instead of treated as 0: NaN / +-inf do not mean "progress is 0"
but that the reporter miscalculated. Treating them as 0 would make the bar **jump back to the start
of the clip** (the symptom being fixed), while dropping costs only one progress event; the next
normal report makes up for it. With fan-out, the caller must have declared the unit with
`ClipUnitGuard`; without it a single unit is assumed, so equivalent mono and export paths with no
fan-out need nothing extra.
