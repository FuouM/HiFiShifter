# slipWindow.ts

Source: `frontend/src/components/layout/timeline/hooks/slipWindow.ts`

The source-window shifting geometry for Slip (internal offset) drags.

## Main content

Converts the "horizontal displacement of the pointer" into the shift of the clip's **source window** (`sourceStartSec` / `sourceEndSec`): the length and the timeline position do not change; only the source interval that the clip draws from inside moves.

## Why a separate module

This logic used to exist only inside the old implementation's `useSlipDrag`. The render kernel's "Alt + drag the middle of a clip = adjust internal offset" needs the **same** semantics. Two copies would diverge on the branches reverse / loop / non-content-bearing (MIDI or empty material), and the differences between those branches show only in what you hear / the waveform, which is very hard to attribute.

## Three branches (the geometry now lives in `features/session/clipSourceWindow`)

1. `loopEnabled`: both ends of the window wrap modulo the content duration (floor_mod), consistent with the render/engine wrap mapping; when the content duration is unknown it keeps plain shifting (to avoid getting stuck). If the span collapses to 0 after wrapping (the window equals exactly one full period), the unwrapped shift is kept — the span is the information that matters.
2. Non-Loop **forward** (whether the source is audio or MIDI): the derived model: end = start + length × rate; the part beyond the media renders silence (leading/trailing symmetric and unbounded).
3. Non-Loop reverse: only a whole shift, keeping the span unchanged (`sourceEndSec` is the reverse anchor, and the span may legitimately be greater than length × rate).

Warning: an earlier round wrote the condition of branch 2 as "and **has source media**", so a pure MIDI take fell into branch 3 and Slip only shifted without changing the span — while its span could already be 0 on entry. The criterion is now the **anchor semantics**: `loopEnabled || reversed` (see `clipSourceWindow.isSourceWindowAnchored`).

## Direction semantics

The playback timeline of a reversed clip is mirrored, so the source window must shift **opposite** to the pointer.

## Relation to other modules

- Upstream: `useSlipDrag` (old implementation DOM drag) and `TimelinePanel` (kernel gesture).
- Dependency: content-duration resolution from `utils/loopRender`, the ClipInfo type from `features/session`, and the window geometry (single implementation) in `features/session/clipSourceWindow`.
- Downstream: the return value is written directly into `session/setClipSourceRange`, then persisted by the backend `patch_clip_state`; both sides have a span gate (see G-04).
