# dispatchContext.ts

Source: `frontend/src/features/keybindings/dispatchContext.ts`

Action dispatch context: **who** is dispatching this action.

## What it solves

"Hold repeat" (`holdRepeat`) used to be terminated only by `keyup` / `blur`, while the mobile drawer, menus and detached-window forwarding go through the **same** `handleKeybindingAction` — so "tap undo once" would become "undo every 50 ms, never stopping" after 400 ms. Half of the user-reported "undo/redo is almost unusable" came from here: one click undid the whole project's history.

## Why no timeout fallback is added to `beginHoldRepeat`

The fallback duration can only be a guess. When the user really holds Ctrl+Z for three seconds, the fallback would cut the hold off; and a synthetic dispatch has no such thing as "holding". Modelling "is there a key to hold" **explicitly** is the only solution that never hurts the wrong case.

## Why the default is keyboard

All existing call sites (the real keyboard in `useKeybindings`, detached-window forwarding) keep their original behavior; the change lands only at the few **synthetic dispatch** places — so desktop has zero regression.
