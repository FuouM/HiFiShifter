# KeybindingsActionRow.tsx

Source: `frontend/src/components/layout/keybindings/KeybindingsActionRow.tsx`

One row in the shortcut settings window: action name + list of binding chips (each chip is also a recording trigger) + an add button.

## Why a separate file

`KeybindingsDialog` used to inline this whole block in the group map (about 100 lines of JSX); with the search box and category navigation added it would approach 700 lines. This component is pure presentation + callbacks and is the most natural split point: after extraction the main file is only orchestration.

Only "what one row looks like" lives here, not "which rows are filtered in" — the latter is in `keybindingSearch.ts`.

## One action can have several keys

The row renders **all** chips of `bindings`:

- left click on a chip → record into **that slot**;
- left click on that chip while recording → clear that slot (delete it when there is more than one slot, set it to "none" when only one remains);
- right click on a chip → delete that slot (when only one remains, the caller turns it into reset-to-default);
- trailing `+` → append a slot and start recording immediately.

Interaction deliberately uses only left/right click plus an explicit `+`: this is the natural generalization of the two existing gestures (left click records / right click resets) to multiple bindings, with no need to introduce drag or dropdowns.

## Why chips and `+` have fixed sizes

While recording, the chip text changes from "current key" to "press a key…", and `+` is disabled because it cannot append — if widths followed content, the whole row would jump left and right at the moment of the click (this "buttons not aligned" is exactly what the user reported). So:

- chips have a **fixed width** + ellipsis (the full text goes in `title`, visible on hover);
- the **position of `+` is permanent** (the non-modifier action always occupies this cell) and it is only disabled when appending is impossible.

Thus entering / leaving the recording state and appending / deleting slots never moves any existing element.
