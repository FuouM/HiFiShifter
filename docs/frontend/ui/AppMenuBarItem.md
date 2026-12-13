# AppMenuBarItem.tsx

Source: `frontend/src/ui/AppMenuBarItem.tsx`

One dropdown item of the menu bar: a trigger + the **trio** of an anchored menu (anchor ref / menu ref / open state).

## Why this small component must exist

The menu bar has 8 dropdowns. Letting each author write `useRef` + `useState` + `<AppAnchoredMenu>` separately would give 8 copies of "copy what is next to it" code — and this repo has repeatedly paid for that (the menu-item class once grew 6 versions across 6 files). After converging to one place, "how a menu-bar dropdown opens, closes, and how the keyboard enters it" has only one answer.

## Why `open` is controlled

Only one dropdown may be expanded at a time. If each dropdown held its own `useState`, opening a second one by keyboard would not close the first (with the pointer, "click outside to close" happens to be right; the keyboard path has no pointerdown). Keeping "which one is currently expanded" in one state of the menu bar itself makes this constraint hold structurally.
