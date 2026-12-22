# commitOncePerFrame.ts

Source: `frontend/src/utils/commitOncePerFrame.ts`

Frame-coalesced commit.

## The problem to solve

**Continuous gestures** such as wheel / drag produce dozens of events per unit time, and each event triggers a complete state commit. The cost of a commit is not only "write a number": subscribers recompute the whole derived chain (ruler ticks, grid, waveform) and re-render. One wheel gesture therefore causes dozens of full recomputations, and what the user sees is "twitching", **more obvious the faster they scroll**.

This module coalesces the multiple writes within a gesture into **at most one per frame**: intermediate values are only recorded, not committed, and the last value is committed when the frame arrives. Semantically this is equivalent to "only care where the gesture currently is", which is exactly what continuous value adjustment wants.

Special note: it **cannot commit only once at the end** — then the picture would not follow at all during dragging and the feel would collapse. The granularity of coalescing must be the frame, not the gesture.
