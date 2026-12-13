# DrawToolMenu.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/DrawToolMenu.tsx`

The toolbar's **draw tool family** split button and mode menu.

The draw family contains three tools: freehand, line and vibrato. The button shows the current tool remembered by the family, and the small triangle at the bottom right means "the family has other modes"; right click (or long press) opens the menu to switch. The menu also hosts the vibrato preset sub-panel (`AppSubMenu`) and an "open preset management" entry.

## Why a separate file

It is a toolbar button **with a popup layer**: when the four layers of button, anchor shell, menu and sub-panel are mixed into the toolbar's inline layout, the causal relationship between horizontal shrinking (`minWidth: 0`, `hideAt` yielding) and popup positioning cannot be read. After splitting, "how the button is laid out" and "what the menu contains" each stand on their own.

## Anchor shell

The menu body is mounted to `document.body` (see `AppAnchoredMenu`); the `Box` here only provides the rectangle for "where the menu should attach", so it must always stay mounted — it cannot be hidden along with the toolbar tier.
