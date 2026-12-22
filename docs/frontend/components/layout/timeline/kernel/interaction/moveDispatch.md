# moveDispatch.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/moveDispatch.ts`

Timeline render kernel · per-frame gesture dispatch table.

## Main content

The **pure function** `resolveMoveDispatch()` that maps "the current gesture kind" to "which previewer this pointermove should call", and the gesture-kind union `TimelineGestureKind`.

## Purpose: why it must be extracted

The host's `onGesturePointerMove` was originally a chain of `if (gesture.kind === …) apply…()`. This structure has **no exhaustiveness guarantee**: when a new gesture is added (or is created in an upgrade-on-threshold branch like `snap-offset-drag`), missing one link in the dispatch chain does not fail compilation. The symptom is "this control cannot be dragged / freezes after one drag", not an error.

A measured incident: the snap offset (◣) handle lacked a dispatch branch (the only one missing among 9 gesture kinds). So `applySnapOffsetPreview` had only 2 references in the whole file (the definition + that one upgrade call), each drag dispatched the preview only **once**, and the marker stopped at the instant it crossed the 4px threshold. The manifestation was "the alignment marker cannot be moved correctly".

After extracting it into a pure function, tests can make table-driven assertions over the **full set of gesture kinds**: any new kind that is forgotten (returning a null it should not) fails the regression test immediately. The host side still uses an explicit `switch`, so the dispatch targets are clear at a glance.

## Relation to other modules

- Upstream: called every frame by `onGesturePointerMove` of `host/timelineKernelHost`.
- Downstream: the host calls the corresponding `apply*Preview` according to the return value.
- Independence: pure function, with no dependency on DOM / React / the host's local types, directly unit-testable.

## Maintenance note

When adding a gesture you **must** update both `TimelineGestureKind` and `resolveMoveDispatch`, and add a table-driven case (`moveDispatch.test.ts` already covers the full set).
