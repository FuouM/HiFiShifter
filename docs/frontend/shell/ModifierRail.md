# ModifierRail.tsx

Source: `frontend/src/shell/ModifierRail.tsx`

Modifier-key row: puts "hold Ctrl and drag" onto the screen.

## Why this is the watershed for whether mobile is **usable**

The 29 pure-modifier actions (`modifier.*`) in the whole repo cover six kinds of operation: slip editing, copy-drag, range selection, no-snap, fine adjustment and parameter deformation — they are the core capability that distinguishes this editor from "cutting a piece of audio". A touchscreen has no second input channel to "hold", so without this row mobile would only have "select, drag, delete".

## Why two states (one-shot / locked)

See `features/keybindings/modifierState.ts`. Interaction: **tap** = one-shot, **long press** = lock. These two gestures are on the same area of the chip, so the long press must be clearly longer than the jitter of a tap (500 ms, and a displacement over 8px cancels it).

## Why horizontal scrolling and not wrapping

Wrapping 29 chips would take half the screen height, while their use scenario is "I'm about to drag, first pick a modifier" — one row, swipeable, ordered by usage frequency is enough.
