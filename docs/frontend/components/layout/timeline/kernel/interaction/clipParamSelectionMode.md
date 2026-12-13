# clipParamSelectionMode.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/clipParamSelectionMode.ts`

Timeline render kernel · how the right-click gesture "audio block range → parameter editor selection" is written.

## Main content

Decides in which way a "right-click on an audio block (holding `modifier.clipRangeToParamSelection`, default Alt)" should rewrite the parameter editor selection: `"replace"` (replace with this range) or `"toggle"` (if the block's range is already fully covered it is carved out, otherwise it is merged in).

## Purpose

The multi-range selection of the parameter editor has two sources: a **click** (replace) and a **right-click while holding `modifier.clipRangeToParamSelection` (default Alt)** (merge in / carve out). The kernel is only responsible for recognizing the gesture and the modifier key; the real selection arithmetic is on the `PianoRollPanel` side.

## Why a pure function

This gesture was **swallowed whole once by a merge** in history: it was originally written inside the old `ClipItem` component, which was then deleted by the "kernel is the only path" rework, and the gesture vanished with it. But the receiving end (the `add` / `toggle` branches of `PianoRollPanel`) was still there, so it manifested as "the feature silently stops working, with no error whatsoever". With a pure function + unit tests, no matter how the host is rewritten, "Alt + right-click = toggle" has an executable assertion pinning it.

## Relation to other modules

- Upstream: `host/timelineKernelHost` calls it at the right-click gesture finalize.
- Downstream: `TimelinePanel` puts the result into the `mode` field of `hifi:editOp/selectClipParamRange`; `PianoRollPanel` then calls `addBeatRange` / `toggleBeatRange` accordingly.
- Independence: depends only on `isModifierActive` (a pure function) and the `Keybinding` type; no DOM / React.

## Why Alt + right-click

A click is already taken by "replace selection". On the timeline Ctrl belongs to multi-select toggling and Shift to range selection, while Alt is empty at the level of **clicks** (its timeline bindings are all drags: slip / stretch / fade curvature), so it conflicts with no existing gesture. A right-click carries it because left double-click on the clip body was removed: it is easily confused with multi-click mis-touches of ordinary "select clip", and it would also switch the copy/cut focus to the parameter editor side, disturbing clip copy/cut.
