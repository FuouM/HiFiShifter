# pianoRollKernelData.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/host/pianoRollKernelData.ts`

Parameter editor kernel · host data mirror

## Contents

Declares the data shapes the host must read from the React side each frame: project duration, the current parameter's **value-range viewport** (`min` / `max` / `span`), and the grid geometry input needed by the phase-2 GL scene layer (including the piano background's black-key row bands and scale highlight).

## Purpose

The host is a long-lived imperative runtime object; if it held React state or the Redux store directly, data updates would force the host to be rebuilt (losing scroll position and gesture state). The data mirror decouples "what callbacks use" from "when React re-renders": the panel updates mirror fields on each render, and the host reads them live at frame commit.

## Why the value range has only min/max/span and no center

The true value of `center` is the kernel's pixel `scrollTop` (the single source of truth). Putting another `center` in the mirror would create two truth sources, and scrollbar dragging and panel writes would overwrite each other. Only conversion parameters (value-range bounds and span) are provided here; `center` is always derived by two-way conversion through `verticalValueScroll`. Note that the `center` in `grid.view` is **a different thing**: it describes the value-range viewport center, is held by the panel in its own ref (same source as the vertical scrollbar position), and is not the kernel's pixel truth.

## Relationship to other modules

- Upstream: `PianoRollPanel` constructs the mirror object and updates its fields on each render.
- Downstream: `pianoRollKernelHost` reads it at frame commit, value-range conversion and GL geometry building.
- Independence: pure types + no logic, no dependency on DOM / React.
