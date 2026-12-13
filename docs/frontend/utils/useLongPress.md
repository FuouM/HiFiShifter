# useLongPress.ts

Source: `frontend/src/utils/useLongPress.ts`

Long press → context menu.

## Why "synthetic contextmenu" instead of adding a touch branch to each of 136 handlers

The whole repo has 136 `onContextMenu` (in 52 files), covering segments, tracks, parameter blocks, dock tabs, file rows… Rewriting them one by one means 136 chances to miss one, and the symptom of a miss is "this object cannot be right-clicked on a phone", with no error whatsoever.

The idea of the synthetic event: when the long press fires, **dispatch a real `contextmenu` event** to `document.elementFromPoint(x, y)`. The browser then delivers it to that element along the normal capture/bubble path, so **every** `onContextMenu` handler is called just like a desktop right-click — without changing a single line.

## Why not `el.dispatchEvent` directly on something else

React 17+ attaches event listeners on the root container, and an event must **bubble from the target element to the root** to be caught by React. `elementFromPoint` gives the deepest target, and `dispatchEvent` on it (`bubbles: true`) walks the full path exactly.

## Why arbitration is needed

See `longPressArbiter`: the starting posture of a long press is exactly the same as that of drag-reordering.
