# dragDirection.ts

Source: `frontend/src/features/session/dragDirection.ts`

The mode table and switching rules of drag direction — the single source of truth for the toolbar "drag direction" button.

## Main contents

- `DRAG_DIRECTIONS_BY_TOOL`: the directions **actually available** for each tool; the order is the cycle order of left-click / the `D` key;
- `DEFAULT_DRAG_DIRECTION_BY_TOOL`: factory direction (`initialState` takes it directly);
- `nextDragDirection`: cycle to the next direction (toolbar left-click, global `D` key, right-click / `D` during a drag);
- `isDragDirectionForTool`: whitelist before writing (shared by the reducer and settings hydration);
- `resolveDragDirectionTool` / `resolveDragDirection`: which direction field the current tool reads.

## Why there is **no** boolean in the state

Drag direction is not "one feature + one mode" but **mutually exclusive values on one axis**: free / X only / Y only. The three directions are exhaustive and exclusive, and there is no on/off orthogonal to them — "free" is itself one of the values, not "off". So the state has only one direction field; left-click cycles through them (word-for-word the same as the `D` key), and right-click picks one directly. The button is highlighted at `仅 X` / `仅 Y` (X only / Y only); that is a render conclusion derived from the direction on the spot (see `panel/DragDirectionButton`), not a second state.

## Contrast with auto scroll

There the "off" is another axis (whether to follow), orthogonal to the mode, so the button has an on/off state and the menu lists only modes. The difference in shape comes from the difference in **state models**, not from style drift.

## Why the direction set varies with the tool

`y-only` is meaningful only under the select tool: for the draw / line / vibrato tools the horizontal displacement is itself "time advancing", so locking the vertical leaves only a horizontal line (which is exactly the semantics of `x-only`), and conversely locking the horizontal would repeatedly write the same value in the same frame and draw nothing. So those two tools have only `free` / `x-only`, and their menu has only two items — a difference in tool capability, not an omission.

## Relation to other modules

- Upstream: `sessionSlice/dragDirection` (two reducers), `sessionSlice/initialState` (factory value), `sessionSlice/extraReducers/runtime` (whitelist for settings hydration).
- Downstream: `panel/DragDirectionButton` (icon / menu / tooltip), `usePianoRollPanelModel` (resolves the current tool into direction and scope, feeding the gesture layer).
