# DragDirectionButton.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/DragDirectionButton.tsx`

Drag-direction button: left click cycles the direction (free → X only → Y only), right click picks one directly.

## Why it is not "switch × mode"

Drag direction is a **mutually exclusive value on one axis**: free / X only / Y only. The three are exhaustive and exclusive; there is no "on / off" orthogonal to them — "free" is itself one of the values, not "off". So the state has only one direction field and **no second boolean**: left click cycles in turn (verbatim equivalent to the `D` key and right click during a drag), and right click picks one directly in the menu.

## The highlight still exists, but it is derived

For `X only` / `Y only` the button lights up (solid accent color), and for `free` it goes dark — this is a **rendering conclusion** of "are we currently on a restricted value", computed on the spot from the direction field rather than stored as a separate switch. The adjacent "auto scroll", "ripple edit" and "pitch snap" really do have switches because their state models genuinely have one more orthogonal axis (follow or not / snap or not); there is no such axis here, so none is stored.

## The icon draws the direction

Three inline SVGs share the same 15×15 grid: bidirectional diagonal arrow / horizontal bidirectional arrow / vertical bidirectional arrow. The tooltip is always "function name: direction name" (`拖动方向：仅 X`), and it is also the aria-label — the accessible state of a cycling button is conveyed by this name, and the highlight is only a visual restatement of the same information.

## Two differences from sibling buttons

1. **The direction set varies with the tool**: draw / line / vibrato have only `free` / `X only` (horizontal displacement is itself time advancing; locking vertical leaves only a horizontal line, and locking horizontal draws nothing), while the select tool adds `Y only`. The menu items are therefore determined by `activeDragDirectionTool`, and the mode table is in `features/session/dragDirection`.
2. **`(D)` at the tail of the bubble**: left click and the `D` key are **the same action** here (both cycle), so the hint is literally accurate; it is the only direction button in the toolbar with a shortcut key (the undo / redo bubbles likewise carry a parenthesized shortcut).

## Why the state lives in this component

The menu has only one fact, "is it open", and closing is fully taken over by `AppAnchoredMenu`'s `onClose` (same pattern as `AutoScrollButton`). Putting it in the panel model would only add three lines of state to a file that has already reached its line budget, and no other code in the model needs to know the menu is open.
