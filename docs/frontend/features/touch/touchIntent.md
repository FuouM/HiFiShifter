# touchIntent.ts

Source: `frontend/src/features/touch/touchIntent.ts`

Touch intent: what a given touch actually means.

## Why this layer must exist

In the two core canvases (timeline kernel / parameter editor) the word `"touch"` appeared **0 times** — all touch adaptation stopped at the shell layer (top bar, drawer, menus), and entering a canvas went back to desktop semantics: wheel to scroll, right-click to pop a menu, drag on blank space to box-select. So "scrolling" on a phone was simply not implemented, and the user could only drag that 8px thumb.

This module compresses "what is pressed + how many fingers + the current tool" into a **single** decision table shared by both canvases. It is a pure function, so the table can be pinned by unit tests and trusted by both canvases at once — rather than each writing a "roughly like this" judgement.

## Decision table (the only copy)

| Fingers | Hit             | Tool | Intent |
| ------- | --------------- | ---- | ------ |
| 2       | any             | any  | pinch  |
| 1       | empty           | any  | pan    |
| 1       | ruler           | any  | edit   |
| 1       | editable object | any  | edit   |

## Why empty → pan is the key

This is the only way "the canvas is scrollable" is implemented on mobile. Desktop relies on the wheel; touch can only rely on "drag on blank space". And "blank" is exactly where hit testing returns null, so no new geometry is needed — the decision table reads existing hit results.

## Why ruler does not pan

The ruler's only semantics is the playhead; making it scrollable would turn "I want to move the playhead" into "I scrolled the page", and on a finger these two are indistinguishable except by the hit.
