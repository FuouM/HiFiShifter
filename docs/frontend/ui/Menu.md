# Menu.tsx

Source: `frontend/src/ui/Menu.tsx`

Context-menu primitive — the **only** implementation of hand-written right-click menus in the app.

## Why hand-written instead of Radix ContextMenu

This is an existing decision, kept: the timeline and notebook menus must cooperate with the canvas's gesture system (for example pointer capture, the right-drag guard), and Radix's portal menu would break that chain. The project has already written this decision at the top of `DockTabMenu`.

## The three problems it solves

1. **Drifting menu-item appearance.** The audit found the same "menu item" having 6 sets of classes in 6 files: `text-qt-sm` / `text-qt-md` / `text-qt-xs`, `hover:bg-qt-button-hover` / `hover:bg-qt-hover` / `hover:bg-qt-highlight hover:text-white`, and three row paddings `py-1` / `py-1.5` / `py-2`.

2. **Missing keyboard accessibility.** **None** of the 12 hand-written menus had arrow-key navigation, only Esc. After opening a context menu, a keyboard user could only press Esc to close it and could not select any item.

3. **Differing positioning and layering.** Some clamped by an estimated size, some did not, and z-index had 4 levels from `z-50` to `z-9999` (two of which were even higher than dialogs).

This component does each of the three once: a single class source, a complete keyboard model, clamping by measured size + the `--qt-z-menu` layer.

## Style sources of shell and items

The className in this file is only structural classes: shell `hs-menu`, item `hs-menu__item`, title `hs-menu__label`, separator `hs-menu__separator`. The values (background / radius / shadow / row height / hover colour / disabled colour) are all decided by the "context-menu style model" block of `src/index.css` — hand-written menus (those that need inline sliders / input boxes / two columns) attach the same set of classes, so the two sides can no longer drift. This is also why the `ITEM_BASE` constant was deleted: it copied the values into TypeScript, where the CSS copy could not reach it.

## Scrolling

The content of all three primitives is wrapped in `<MenuScrollScope>`: the shell has no scrollbar, only two sticky hint rows. The padding therefore moved to `.hs-menu__content` (see the explanation in `index.css`).

## Division of the two data markers

`data-hs-context-menu` is written in **two** ways with different meanings:

- `="1"`: this is an **opened** menu surface. The timeline's closing logic uses it to decide "the click is inside the menu"; nowhere else may use it as the criterion for "a menu is open" (a resident element carrying this value would make the criterion always true).
- No value: a resident **anchor** container (the `position: relative` wrapper of a toolbar button), meaning only "a menu will grow here". The comment of `AppTooltip` records why the two must not be conflated.

## Menu surfaces must be mounted in the theme scope and outside the document flow

`AppContextMenu` is portalled by the caller, and `AppAnchoredMenu` portals itself. Left inside the layout box that triggered it, it is clipped by any `overflow: hidden` along the way — measured, a parameter-editor toolbar dropdown has to pass through 9 layers, with visible height 0px (see `.hs-menu--submenu` in `src/index.css`). The mount target uses `menuPortalContainer()`: it prefers `.radix-themes` to get the full set of Radix tokens, and falls back to body when there is no theme.
