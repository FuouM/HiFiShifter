# keyboardScroll.ts

Source: `frontend/src/components/layout/renderKernel/keyboardScroll.ts`

Render kernel · vertical keyboard-scroll target resolution (**shared** by the timeline and the parameter editor)

## Main content

Resolves the four keys PageUp / PageDown / Home / End into a target vertical scroll position.

## Purpose: why the kernel must implement it itself

In kernel mode the native scroller is a **passive mirror**, and its `scroll` events are ignored as echoes (each frame the host writes the kernel's truth back to the DOM, the event carries no origin and cannot be told apart from user input). In the old implementation these four keys took effect through the **browser's native scrolling** — once echoes are ignored, nobody adopts the change from that native scroll, and keyboard paging would **fail completely**. So keyboard scrolling must be brought into the kernel: both the parameter editor kernel and the timeline kernel listen to these four keys and share this module's resolution.

## Why the page step is "viewport height − 20" and not "viewport height"

This is Chromium's own page step (`kPageOverlap = 20`, leaving a 20px overlap for continuous reading). The old parameter editor implementation used native scrolling, and measurement (5 viewport heights, error 0) confirmed exactly this formula: viewport height 823 → step 803; 623 → 603; 323 → 303; 423 → 403; 1023 → 1003. Using a full screen would differ from the displacement before migration; that is a change of feel and is outside the migration's scope.

## Relationship with other modules

- Upstream: the keydown listeners of both `pianoRollKernelHost` and `timelineKernelHost` call it.
- Downstream: the target value goes to each one's `ScrollKernel.setScrollTop` (clamping is done uniformly there).
- Independence: pure function, depends on neither DOM nor React. It therefore lives in the shared `renderKernel` directory rather than under either panel's directory — otherwise `timeline` would have to depend backwards on `pianoRoll`, forming lateral coupling.
