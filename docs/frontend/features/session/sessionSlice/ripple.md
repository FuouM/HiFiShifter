# ripple.ts

Source: `frontend/src/features/session/sessionSlice/ripple.ts`

The two reducers of ripple editing (switch + direction).

## Main contents

- `toggleRippleEnabledReducer`: the switch (toolbar left-click).
- `setRippleScopeReducer`: the direction (toolbar right-click menu).

## Why a separate file

The same reason as `./autoScroll`: the two are two orthogonal axes of the same family of state, and only together can it be seen at a glance that they do not affect each other; and `sessionSlice.ts` has a **hard line budget** (`tests/fileSizeBudget.test.ts`, only lowered never raised) — writing design records like "why the axes are split" and "why illegal values are silently ignored" in the main file would immediately break the budget.

## Why there is no longer a `cycleRippleMode`

In the old version left-click cycled among three values (off / track / all), so "turn off from all tracks" took two steps, and the cycle order mixed two orthogonal dimensions into one line. Now left-click only toggles the switch — fully isomorphic to the adjacent "auto scroll", with consistent muscle memory.
