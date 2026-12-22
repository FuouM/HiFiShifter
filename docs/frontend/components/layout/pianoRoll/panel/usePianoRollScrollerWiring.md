# usePianoRollScrollerWiring.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollScrollerWiring.ts`

The parameter editor's **scroll container and axis column wiring**: connects native DOM events to the model.

## Why a separate hook

This segment used to sit between the hover-popup recomputation and edit command dispatch (in the later part of the model), and its content is facets of one thing: adoption of the native `scroll` event (the vast majority being **echoes** caused by kernel mirror write-back), wiring of the self-drawn scrollbars' wheel / paging / dragging, the ruler wheel, the axis column's two interaction hooks, and resetting the cursor and context menu when the tool mode switches.

## Ownership unchanged

All state still belongs to the panel: `scrollerRef` / the scrollbar refs come from `usePianoRollViewport`, and `setCanvasCursor` / `setCtxMenu` / `setAxisValuePreview` are the panel's own state setters. This hook only moves the statements into a sub-hook, so hook order, effect registration order and dependency arrays are identical statement for statement to before the split — the call site must stay fixed at its original place in the model.

## Coordinate convention

The native `scroll` event reports **native coordinates**, while the kernel and the layers use **draw coordinates**; the conversion is done at the `syncScrollLeft` and the host's `horizontalOffsetPx` boundary (see the header of `usePianoRollViewport`).

## Known impact on lint

After refs and state setters change from "results of `useRef` / `useState` in this function" to "values passed in from another hook via parameters", `react-hooks/exhaustive-deps` can no longer prove their reference stability, so each of these effects gains one missing-dependency warning. That is a **false positive** — their identity is exactly the same as before the split (identical within one render). So that real dependency problems are not drowned in noise, each of these places carries an exemption comment stating the reason (same origin as the explanation in `usePianoRollViewport`).
