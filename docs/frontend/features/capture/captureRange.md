# captureRange.ts

Source: `frontend/src/features/capture/captureRange.ts`

The project-second interval being captured — **the single source shared by the timeline and the parameter editor**.

## Domain

The bands are in the **project content domain**: where the material will land in the project. The right
edge is the presented frontier, i.e. the host UI cursor (`uiPlayheadFrame`), capped at the content write
head. The backend has already applied every correction; the frontend **must not** subtract an offset
again, otherwise the band is shifted left as a whole.

## The monotonic gate

`gateCaptureBands` keeps the right edge from moving back a few milliseconds when the visual clock is
corrected. It applies only within one recording generation. Each kernel host owns one gate, because it is
state across frames.

## Why it must be decoupled from any one component layer

In the plugin the capture range is information that the **main work surface** (the parameter editor) also has to see, and the two panels may not be visible at the same time (side-by-side tabs). If this conversion were hidden inside the timeline layer, the parameter editor would never see it — with only the parameter editor open, nothing at all moves on screen during a capture.

## Why a derived function and not a second store

The truth is already in `captureStore` (the two groups of frame numbers `capture` and `span`). Another copy of state would need a second publish point, and two publish points inevitably get ordering differences and omissions — showing up as "the band moves on the timeline but not in the parameter editor". Deriving from and subscribing to the same snapshot structurally excludes that divergence.
