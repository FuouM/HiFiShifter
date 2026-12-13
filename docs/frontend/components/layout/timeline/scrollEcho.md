# scrollEcho.ts

Source: `frontend/src/components/layout/timeline/scrollEcho.ts`

The **mirror-echo** decision for native scroll containers (shared by the timeline track header and the parameter editor scroller).

## Main content

Decides whether "the native scroll offset reported by the container (`scrollLeft` / `scrollTop`)" is merely an echo caused by the mirror write-back, and therefore should not be adopted as user input (in particular, it should not push the shared viewport back accordingly).

## Purpose: why it is needed, the root cause of the vertical "sticky, as if being snapped"

In kernel mode the native scroll container is only a **passive mirror**: the truth is in the kernel (`ScrollKernel`), and the host / panel writes the truth back to the container's `scrollLeft` / `scrollTop` every frame. This write triggers a native `scroll` event, and the event carries no source. Taking the timeline track header as an example, the event chain is:

```
syncDom writes trackList.scrollTop (unquantized)
  → native scroll event (onScroll in TrackList.tsx)
  → reads back the **quantized, one-frame-lagging** el.scrollTop
  → onScrollTopChange → TimelinePanel → host.setScrollTop(lagging value)
```

Measured (1920×1200, 40 steps dragging the vertical scrollbar): `setScrollTop` was called 19 times, **all 19** came from the `onScroll` chain above, and every `delta` was negative (−9.1 … −9.5): the kernel was advancing but was pulled back by about 9px each time; the inputs were quantized values (9.5 / 28 / 46.5 / 65.5), while the kernel was at that moment at 18.65 / 37.3 / 55.95. The frame-by-frame back-and-forth is the user-reported "sticky, as if being snapped".

## Why this chain cannot simply be deleted

The native container **does** carry a class of real input that goes through no JS at all:

- Track header: when focus is on a control inside the container, the browser's native **scroll-into-view** (Tab / arrow keys moving focus) changes `el.scrollTop` (measured: focusing the last control → 0 → 308; PageDown → 132; End → 361);
- The parameter editor scroller: touch drag, touchpad inertia and focus scrolling into view are the same.
  These can only arrive through the native `scroll` event. So the **source must be distinguished**, rather than ignoring everything across the board.

## Criterion: compare with the "last mirror-written value", not with the "kernel's current value"

The earlier approach compared the event value with the **kernel's current value** (`Math.abs(kernel position - native position) < 0.5`). This necessarily fails during continuous scrolling / zooming: the kernel advances every frame, and the event reports the value mirrored on the **previous frame**, so the two can differ by a whole frame of displacement and the echo is accepted as user input. The consequence is not just jitter of this container: once the parameter editor pushes such a quantization error back into the shared viewport (`syncScrollLeft`), the timeline is also pushed along, and the two panels enter a sub-pixel back-and-forth (the root cause of "wheel zoom still twitches after enabling sync").

The correct comparison baseline is **the value last written into the container**: an echo reports exactly that value (the browser quantizes to device pixels, with a bounded error), whereas real input takes the container to **another** value. This is the same idea as the solution for the horizontal axis (the source marker of `onUserScrollLeft`): **judge the source, not the distance to the current truth**.

## Relation to other modules

- Upstream: the mirror writer provides the "last written value". For the timeline it is the host (the dedup variable of `syncDom`, exposed through `TimelineKernelHost.getMirroredTrackListScrollTop()`); for the parameter editor it is the panel itself (the two lines in `onFrame` that write the container, see the mirror ref of `PianoRollPanel`).
- Consumers: `TimelinePanel.handleTrackListScrollTopChange` (vertical) and `PianoRollPanel.onScrollerScroll` (both axes).
- Independence: pure function, no DOM / React dependency, directly unit-testable.
