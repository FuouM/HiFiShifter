# trimSourceWindow.ts

Source: `frontend/src/components/layout/timeline/trimSourceWindow.ts`

The **source-window conversion** for trim / extend (the only definition).

## The problem to solve

When dragging a Clip edge to extend / shorten, the user's intuitive rule is **independent of whether the clip is reversed**:

> Drag the **right** edge ⇒ the content at the **left** edge stays fixed; drag the **left** edge ⇒ the content at the **right** edge stays fixed.

But "which source position the left / right end of the timeline plays" is **mirrored** when reversed. The backend has one authoritative model for this (`backend/src-tauri/src/state.rs:121` `clip_playback_window_sec`):

```text
Forward:  win = [source_start, source_start + len·rate)   consumed ascending, output not flipped
Reverse:  win = [source_end − len·rate, source_end)       consumed ascending, output flipped as a whole
```

Combined with the convention "consume ascending, then flip as a whole" (the direction contract at `state.rs:108-119`, and the leading silence on the same side at `:155-159`), this gives:

|         | Timeline **left** end plays | Timeline **right** end plays |
| ------- | --------------------------- | ---------------------------- |
| Forward | `source_start`              | `source_start + len·rate`    |
| Reverse | `source_end`                | `source_end − len·rate`      |

That "in reverse, the stored `sourceStartSec` is the **right-end** consumption position" is also pinned directly by the backend normalization: `state.rs:238-253` `normalize_nonloop_source_window` writes `source_start := source_end − len·rate` for reverse.

## The rule of this module

When reversed, the correspondence between "an end of the timeline" and "the source fields" is swapped entirely (left end = `source_end`, right end = `source_start`), so **both the displacement must be negated and the written field must be swapped**:

```text
δsrc = δ · rate · (reversed ? −1 : 1)

                          forward              reverse
drag left edge (right end fixed)   source_start += δsrc   source_end += δsrc
drag right edge (left end fixed)   source_end   += δsrc   source_start += δsrc
```

Equivalent statement: **the changed field is always the source field corresponding to "the timeline edge being dragged"**, and the sign of the displacement is negated when reversed (because the source-domain direction is opposite to the timeline direction).

Algebraic check (reverse, `se=10, len=4, rate=1` ⇒ `win=[6,10]`; the left end plays 10, the right end plays 6):

- Right edge +1s ⇒ `len=5`, requiring the left end to still play 10 ⇒ `se` unchanged, `win=[5,10]` ⇒ `ss: 6→5 = ss₀ + δsrc` (`δsrc = −1`) ✓
- Left edge +1s (shortening) ⇒ `start+1, len=3`, requiring the right end to still play 6 ⇒ `ss` unchanged, `win=[6,9]` ⇒ `se: 10→9 = se₀ + δsrc` (`δsrc = −1`) ✓

Another equivalent formulation is "fixed-end field + new length": in both directions the window relation is always `se = ss + len·rate` (the same formula for forward and reverse), so **once you know which end is fixed, the other end is derived from that formula**. This module chooses the displacement form because it depends only on `deltaSec` and does not require the incoming source window to have been normalized.

## Loop

The `sourceStartSec / sourceEndSec` of a Loop clip are **wrap phase anchors** (for the period D see `state.rs:296-307`), not a consumption window, so the two edges are asymmetric:

- **Right edge**: change only the length. The phase anchor decides "which position of the media the **left end** of the timeline plays", and moving it would take the left end away with it (violating "left end fixed"). The extra length is filled by the wrapped content.
- **Left edge**: the anchor must change: the left-end content should move with the drag, while the right end is decided jointly by "anchor + length", so adjusting the anchor in the opposite direction by `δ·rate` keeps the right end unchanged (the same formula as non-Loop). The anchor wraps modulo into `[0, D)` to stay canonical (the consumer interprets it with `floor_mod` anyway; wrapping merely prevents the value from drifting unboundedly after many drags).

**A past defect**: treating Loop uniformly as "change length only" (the right-edge rule) made **dragging the left edge write no anchor at all** ⇒ the right-end content ran away as the length changed (measured: after dragging the left edge by 1s, the right-end source position went 4 → 5). The old implementation `useEditDrag` had explicit branches for this (anchor wrap-back for `loop && limitedDelta < 0`, anchor advance for `loop && reversed`), which were lost in the kernel migration.

## Why it must be consolidated in one place

This function was born from a real defect: the single-clip path and the multi-selection path each hand-wrote this conversion, and **both missed `reversed`**, so dragging the right edge of a reversed Clip changed the left end and dragging the left edge changed the right end: the fixed side was entirely inverted. After the four branches (edge × reverse) collapse into "negate + two edges", the direction appears only once, and structurally there is no second place that could get it wrong.
