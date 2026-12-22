# verticalZoomSettle.ts

Source: `frontend/src/components/layout/timeline/kernel/input/verticalZoomSettle.ts`

Timeline kernel · the "in-flight settle" decision for vertical zoom (**for the fallback path only**).

## Which path it serves now

The **main path** of vertical zoom has changed to "the kernel makes a request → React lands the row height → the row height and the anchor position are applied atomically in the same commit" (see `verticalZoomRequest` and the host's `applyPendingVerticalZoom`). The kernel does not lead React, so no in-flight window is needed. This module only serves hosts that are **not wired up** (no `onRowHeightChange` landing channel, so the kernel can only take effect immediately).

## Main problem (fallback path)

The kernel commits **in the same frame** atomically (row height + anchor scrollTop), while the React-side row height lands only at the next commit. If the new scrollTop is synchronously mirrored into the track header DOM before the row height lands, the container still has the content height of the **old row height**. Once the new position exceeds the old limit it is clamped by the browser, and the scroll event produced by that clamping / scroll anchoring does not match the "last written value", so `isMirrorEcho` judges it as user input feeding back into the kernel, pulling the viewport back from the anchor position. Each zoom notch "jumps into place and then gets pulled back", which is the vertical twitch the user reported.

## Handling

During the in-flight period the track header mirror write is skipped, and it is written once more after either of these conditions is met:

1. React's row height lands (the mirrored row height equals the row height of this zoom request); or
2. Fallback timeout (to prevent skipping forever when the host runs in a test environment detached from React, or when the row height is changed to another value externally).

## Special note

**It is not the main means of "anti-twitch".** The previous fix treated this as the main means, so it only plugged "the echo pulls the viewport back" and missed the other half: the frame where the geometry is drawn with the old row height (see the file header of `sceneRebuildPolicy`). When reading this, do not treat it as a load-bearing structure again.

## Why a separate module

The decision is a pure computation, and only by extracting it can it be unit-tested. This project's Vitest runs in a node environment (no jsdom / WebGL), so the kernel host itself cannot be constructed in tests. Same pattern as `scrollEcho` and `scrollCommit`.
