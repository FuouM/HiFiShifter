# dragDirection.ts

Source: `frontend/src/features/session/sessionSlice/dragDirection.ts`

The two reducers of drag direction (cycle / set directly).

## Main contents

- `cycleDragDirectionReducer`: toolbar left-click, global `D` key, right-click / `D` during a drag — the four entries are **the same action** (iterate through all directions of the tool in turn), so there is only one implementation;
- `setDragDirectionReducer`: toolbar right-click menu (pick one direction directly).

## Why a separate file

`sessionSlice.ts` has a **hard line budget** (`tests/fileSizeBudget.test.ts`, only lowered never raised). These two reducers were already in the main file, but design records like "why the direction set varies with the tool" and "why illegal values are silently ignored" must be written next to the code, and putting them back into the main file would immediately break the budget.

## Why there is no "switch" reducer

Drag direction is a **mutually exclusive value on one axis** (free / X only / Y only); there is no on/off orthogonal to them — "free" is itself one of the values. So left-click is a cycle and not a switch, and the state needs no second boolean (see the file header of `features/session/dragDirection`).
