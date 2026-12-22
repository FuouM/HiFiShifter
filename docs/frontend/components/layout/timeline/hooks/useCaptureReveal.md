# useCaptureReveal.ts

Source: `frontend/src/components/layout/timeline/hooks/useCaptureReveal.ts`

After recording finishes, move the viewport to the span just recorded.

## Why this step must exist

A Capture clip lands on the **host's absolute project time**: if the user starts recording at 1:23, the clip is at 1:23 while the viewport sits at 0:00. The user sees "the timeline is empty" and thinks the recording failed. The backend reports the recorded span (`status.span` → the store's `recordedSpanSec`), and this hook moves the viewport there. This one step alone removes the impression that "what I recorded does not appear on the timeline".

## Why only zoom out, never zoom in

Zoom is the user's view choice. It only zooms out when the recorded span does not fit; if it fits, the current zoom is kept and only scrolling happens (centering the span).

## Why the initial ticket is consumed

The control mounts before the timeline, so the store may already hold a "recording finished" ticket. If it were not consumed, opening a project would make the viewport jump once for no apparent reason.
