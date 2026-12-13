# modifierState.ts

Source: `frontend/src/features/keybindings/modifierState.ts`

Virtual modifier keys: moving "hold a modifier key" from the keyboard onto the screen.

## Why it must exist

The repo has 29 pure-modifier actions (`modifier.*`) and 160 modifier reads. On desktop they are expressed as "hold Ctrl and drag", while on a touch screen there is **no second input channel** to hold. Without an equivalent, slip editing, copy-drag, range selection, no-snap and fine adjustment — these five kinds of operation — are **completely unreachable** on mobile: not "hard to use" but "nonexistent".

## Why a store and not React state

The read points are mostly in event handlers and gesture code (not component render paths), and they need **synchronous** reads. `useSyncExternalStore` is used only on `ModifierRail`, which needs re-rendering.

## Why two states, "one-shot" and "locked"

Both are real needs:

- **One-shot** (tap = the next gesture takes effect, then it resets automatically): consistent with physical modifier semantics, and does not turn all later drags into slip edits when the user forgets to turn it off;
- **Locked** (long press = stays in effect, tap again to cancel): when doing range selection ten times in a row, having to tap first each time is a disaster.

## Why indexed by `ActionId` and not ctrl/shift/alt

The **physical identity** and **semantics** of modifier keys have long been decoupled in this repo: `modifier.clipSlipEdit` is bound to Ctrl by default, but the user can rebind it to Alt. If indexed by `ctrl` here, after the user rebinds in settings the chip on screen would point at the wrong action.
