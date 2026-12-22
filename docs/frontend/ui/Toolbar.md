# Toolbar.tsx

Source: `frontend/src/ui/Toolbar.tsx`

Toolbar primitive — the only appearance source of chrome bars and their buttons.

## The problem it solves

The audit found chrome bars with **6 heights** (32 / 28 / 26 / 48 / 24 / 20px), **4 button sizes** (24 / 20 / 18 / 16 / 20-with-text), and **5 separator approaches**: Radix `<Separator size="2">` (7 places in ActionBar), a hand-made `Box` 1×18px (PianoRoll), the CSS class `.hs-notebook-toolbar-sep` (notebook), a per-tab `border-right` (dock tab bar), and `my-1 border-t` in menus.

These numbers are not necessarily wrong — a 26px panel strip and a 32px main toolbar are different contexts, and forcing them level might look worse. **The problem is that they are scattered magic numbers**: the author of the 7th bar has no way to know which value to take, and so invents another one. This primitive gathers heights into `--qt-bar-*` tokens and separators into one component, so "which value to take" has a single answer while context differences can still be expressed.

## Why it does not have a fixed height like PanelToolbar

Bar height is a property of the **context** (main toolbar / compact panel / status bar), not a private constant of the component. So the caller chooses it from an enum, and the component does not hard-code it.
