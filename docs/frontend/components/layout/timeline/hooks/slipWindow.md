# slipWindow.ts

Source: `frontend/src/components/layout/timeline/hooks/slipWindow.ts`

The source-window shifting geometry for Slip (internal offset) drags.

## Main content

Converts the "horizontal displacement of the pointer" into the shift of the clip's **source window** (`sourceStartSec` / `sourceEndSec`): the length and the timeline position do not change; only the source interval that the clip draws from inside moves.

## Why a separate module

This logic used to exist only inside the old implementation's `useSlipDrag`. The render kernel's "Alt + drag the middle of a clip = adjust internal offset" needs the **same** semantics. Two copies would diverge on the branches reverse / loop / non-content-bearing (MIDI or empty material), and the differences between those branches show only in what you hear / the waveform, which is very hard to attribute.

## Three branches (item by item identical to the old implementation)

1. `loopEnabled`: both ends of the window wrap modulo the content duration (floor_mod), consistent with the render/engine wrap mapping; when the content duration is unknown it keeps plain shifting (to avoid getting stuck).
2. Non-Loop **forward** and content-bearing: the window is given by the derived model: end = start + length × rate; the part beyond the media renders silence (leading/trailing symmetric and unbounded).
3. Everything else (non-Loop reverse / non-content-bearing): only a whole shift, keeping the span unchanged (for reverse, `sourceEndSec` is the reverse anchor, and the span may legitimately be greater than length × rate).

## Direction semantics

The playback timeline of a reversed clip is mirrored, so the source window must shift **opposite** to the pointer.

## Relation to other modules

- Upstream: `useSlipDrag` (old implementation DOM drag) and `TimelinePanel` (kernel gesture).
- Dependency: content-duration resolution from `utils/loopRender`, and the ClipInfo type from `features/session`.
