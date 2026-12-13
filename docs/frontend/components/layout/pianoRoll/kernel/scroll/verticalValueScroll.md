# verticalValueScroll.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scroll/verticalValueScroll.ts`

Parameter editor kernel · vertical "value range ↔ pixel scroll" adapter.

## Contents

Converts between the kernel `ScrollKernel`'s pixel `scrollTop` and the parameter editor's **value-range** viewport (`center` / `span`), and provides the scroll-range constants shared by both sides.

## Purpose

The parameter editor's vertical scroll semantics are **fundamentally different** from the timeline's: the timeline scrolls pixel rows, whereas the parameter editor scrolls the parameter value range — `center` is the value at the viewport center and `span` is the visible value span. The kernel's `ScrollKernel` only understands pixels, so an adapter layer is needed between them.

## Why the mapping is not rewritten

The real conversion is still `verticalScrollTopFromCenter` / `centerFromVerticalScrollTop` in `components/layout/pianoRoll/verticalScrollMapping.ts` (an existing implementation, tuned and validated by the drag and wheel paths). This module only attaches it to the kernel's pixel domain: writing a second ratio formula would make the feel of wheel stepping and drag ratio diverge between the two render modes.

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` on scrollbar drag / wheel / viewport commands.
- Downstream: `verticalScrollMapping` provides the actual mapping arithmetic.
- Independence: pure functions, no dependency on DOM / React; directly unit-testable.
