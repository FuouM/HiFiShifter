# crossfadeGripWindow.ts

Source: `frontend/src/components/layout/timeline/hooks/crossfadeGripWindow.ts`

Geometry of the crossfade intersection grip drag (shared pure function).

## Main content

Converts the "horizontal displacement of the intersection grip" into the target geometry of the **two clips** (start / length / source window), and in reverse mode additionally gives the proportionally scaled fade lengths on both sides.

## Why a separate module

This logic used to exist only inside the old implementation's `useEditDrag` (`type === "crossfade_edges"`). The render kernel's grip gesture needs the **same** semantics. Writing two copies would diverge on the branches "loop / reverse / non-Loop derived window", and those differences show only in the waveform and in what you hear (the source window is wrong but the length is right, which is completely invisible on screen), making them very hard to attribute.

## Two modes (item-by-item identical to the old implementation)

- **Default**: A's right edge and B's left edge move **in the same direction** by the same displacement; the overlap length does not change.
- **Reverse** (`modifier.crossfadeGrip`, default Ctrl/⌘ held): the two sides move in **opposite** directions, the overlap length changes, and both sides' fade lengths are scaled by "new overlap / original overlap".

## Three source-window branches (each side decided independently, same semantics as the slip gesture)

1. `loopEnabled`: change only the length (content wraps by period) or advance the anchor around within the media domain;
2. Non-Loop **forward**: derived window, `sourceEndSec = sourceStartSec + length × rate`; the part beyond the media renders as silence (tail silence / leading silence);
3. Non-Loop **reverse**: `sourceStartSec` (right edge) or `sourceEndSec` (left edge) is the reverse anchor and advances opposite to the displacement; the out-of-bounds part is likewise silence.

## Relation to other modules

- Upstream: `TimelinePanel`'s `handleKernelCrossfadeGripPreview/Commit`.
- Dependency: `readSlipClip` from `slipWindow` (source-window field normalization, single source of truth).
- Independence: pure function, no React / DOM / Redux dependency, directly unit-testable.
