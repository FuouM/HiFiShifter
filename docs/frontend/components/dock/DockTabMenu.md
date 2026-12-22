# DockTabMenu.tsx

Source: `frontend/src/components/dock/DockTabMenu.tsx`

Tab context menu.

## Absorbed from a hand-written shell

This menu used to be a second hand-written implementation beside `AppContextMenu`. The blocker was the **rename input** in the menu's first row (it has its own mode machine: Enter/blur commit, Esc back to the menu). After `AppContextMenu` gained a `header` slot and moved its keydown listener to the bubble phase, the input can take keys ahead of the menu's global handling, and the blocker is gone — entries, contributed items and dangerous items all go through the shell.

## It is the first production user of the contribution point

Third-party / built-in panels can add their own tab-menu items here (see `registerPanelTabMenuItem` in `features/dock/contributions.ts`) — previously a registered panel could only be found in the Window menu.

## Behavior of rename mode

After clicking "Rename" the whole menu turns into the input (items cleared, only the header remains): Enter or blur commits, Esc returns to the item list, clicking outside commits — same as before the absorption.
