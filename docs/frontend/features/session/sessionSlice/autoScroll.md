# autoScroll.ts

Source: `frontend/src/features/session/sessionSlice/autoScroll.ts`

The two reducers of auto scroll (switch + mode).

## Main contents

- `toggleAutoScrollReducer`: the switch (toolbar left-click, shortcut).
- `setAutoScrollModeReducer`: the mode (toolbar right-click menu).

## Why a separate file

1. The two are two orthogonal axes of the same family of state ("whether to scroll" × "how to scroll"); only together can it be seen at a glance that they do not affect each other;
2. `sessionSlice.ts` has a **hard line budget** (`LIMITS` in `tests/fileSizeBudget.test.ts`, only lowered never raised, currently with 1 line of headroom). The reducer bodies are short, but design records like "why illegal values are silently ignored" and "why mode and switch are orthogonal" must be written next to the code — putting them back into the main file would immediately break the budget.

## Relation to other modules

- Upstream: `AutoScrollButton` of `ActionBar` (left-click `toggleAutoScroll`, right-click `setAutoScrollMode`), `persistUiSettings` (persisting), `loadUiSettings` (hydration).
- Downstream: `TimelineTransportBridge` / `PianoRollPlayheadBridge` read these two fields to decide whether this frame follows and with which semantics (see `utils/autoFollowScroll`).

## Why independent functions and not a `SliceCaseReducers` object

The `reducers` of `createSlice` supports "using a function directly as the value for a reducer's name" (`applyClipSyllableAnalysis` is wired this way). This form preserves the payload type inference of the action creator without making the main file aware of every detail of this module.
