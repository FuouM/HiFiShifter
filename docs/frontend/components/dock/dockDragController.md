# dockDragController.ts

Source: `frontend/src/components/dock/dockDragController.ts`

Dock drag controller.

## Why a module-level imperative singleton and not a hook

During a drag we must attach window-level pointermove/up, read the live rectangles of all Zones in the DOM, and dispatch a Redux action at the instant of release. A hook would force "who is dragging" to be threaded through several component layers, while the drag sources (tabs, floating window title bars) and the drop-target resolution (the overlay) live in different subtrees. As a module-level singleton, both sides simply call the same entry point, and the state is broadcast through `dockDragStore` to the one overlay that needs it.

## Interaction semantics (aligned with VEGAS's dock modifier key)

- Dragging a tab without the modifier: dragging out of the tab strip **floats** it; moving horizontally within the tab strip = **reorder**.
- Dragging with the modifier held: **dock** — releasing on a Zone merges/splits into it; releasing on nothing snaps back.
- Same for a floating window's title bar: without the modifier it only moves; with the modifier held, dragging onto a Zone re-docks it.
- Priority: the reorder decision within the source tab-strip band comes **before** the dock intent — the pointer is still on this group's tab strip, so the intent is "adjust this group's order", even with the modifier held (otherwise, in "always dock" mode, in-group reordering would be hijacked by the merge decision into "move to the end of the group").

## Boundary between reorder and split

Decided by "is the pointer still inside the tab-strip band", not by a distance threshold — the former matches tab dragging in Chrome/VS Code and needs no learning; the latter would make "wanted to reorder but split out" a common mistake. Feedback inside the reorder band is a **live order change** (the order is committed each time a tab midpoint is crossed), and the floating ghost is suppressed — the user only wants to swap tab positions, and a floating-window outline popping up would make them think they dragged wrongly (user report).

## Cancel

pointercancel (OS-level cancels such as palm rejection, IME preemption) and Escape both **abort** the drag without committing a drop — the floating preview and the drop hint are only temporary state of `dockDragStore`. The sole exception is reorder: for live feedback it commits the order mid-drag, and on cancel the source group is restored to the pre-drag order (the start index is kept in the session).
