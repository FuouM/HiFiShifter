# scrollbarSpec.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scroll/scrollbarSpec.ts`

Parameter editor kernel · self-drawn scrollbar geometry assembly.

## Contents

Assembles "viewport size / content size / current scroll / scroll limit" into the geometry of the horizontal and vertical scrollbars, for the host to write to the DOM each frame.

## Purpose

The parameter editor used to rely on native scrollbars (`overflow-x-scroll overflow-y-scroll`). With kernel-drawn scrolling the browser no longer provides scrollbars, so they must be drawn here. The geometry computation itself **reuses the timeline kernel's** `computeScrollbar` — the math of the two axes is identical, and a copy would diverge on boundary handling (content smaller than one screen, division by zero).

## Vertical specifics

The "content" of vertical scrolling is not pixel content but the **value range** (see `verticalValueScroll`): the `maxScrollTopPx` the caller passes is the 1600px value range, and `verticalContentSizePx` should be given "value range + viewport height", so that the thumb ratio and drag travel match the old implementation. When omitted it is derived automatically by that formula, avoiding a silently wrong thumb length when the caller forgets to pass it (explicit and derived values are equivalent, see the unit test in the same directory).

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` each frame.
- Reuse: `renderKernel/scrollbars` (single source of geometry and hit testing).
- Independence: pure functions, no dependency on DOM / React.
