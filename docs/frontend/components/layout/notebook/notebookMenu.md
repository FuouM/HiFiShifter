# notebookMenu.ts

Source: `frontend/src/components/layout/notebook/notebookMenu.ts`

The **contents** of the notebook context menu (a pure function; it does not render and does not touch the editor).

## Where the file name comes from: it cannot be called `notebookContextMenu.ts`

This directory already has a `NotebookContextMenu.tsx` (the rendering shell). **The default file systems of Windows and macOS are case-insensitive**, and module resolution does a case-insensitive match before it appends extensions — so `import { NotebookContextMenu } from "./NotebookContextMenu"` would resolve to this pure-logic file, get `undefined`, and fail at runtime with "Element type is invalid" (React only says some component is undefined; it does not tell you the names collided). This was stepped on once in practice: in the full test run only the one for "opening the `⋯` menu" failed, while the other three passed as usual. So the pure-logic layer is named `notebookMenu`, which also happens to line up with the naming of `features/fileBrowser/fileBrowserMenu.ts`.

## Why it is split out as a pure function

The menu contents depend on "what the right click landed on" (link / table / list / image / staging block / text / blank), "whether the editor can currently edit", "whether anything is selected", and "how complete the menu should be". Leaving these decisions in the panel component means they can only be tested by rendering the whole panel — and the panel depends on Redux, Tauri and AudioContext. Once extracted into "given a target and flags, return an array of menu items", every dispatch rule can be unit-tested directly (see `notebookMenu.test.ts`).

## Why flat + `heading` instead of submenus

The items API of `AppContextMenu` does not support nested submenus (`AppSubMenu` is another component for hand-written JSX menus). `AppMenuItemSpec` comes with `heading` (a non-selectable group subtitle), prepared exactly for "sections in a flat menu".

## All actions are optional — this is the pivot of the design

The builder emits only the items for which "the caller provided an action". So the same rules can serve three kinds of caller at once:

- The body panel: provides all actions (it has Redux and insertContext);
- Image / staging-block NodeViews: provide only the actions they know (copy image, save as, rename…), so naturally an item such as "insert playhead time" that they cannot do will not appear.

If actions were required, a NodeView would have to take on a whole set of dependencies it never uses just to reuse this — that is the real coupling.

## Why separators use a marker instead of `separatorBefore`

The separator of `AppMenuItemSpec` hangs on "some item", but the items here are **conditionally produced**: when the first item of a group disappears because the caller gave no action, the separator hanging on it disappears with it (two groups stick together in the menu), or worse — stays in front of an empty group. So an explicit `SEPARATOR` marker is used here and resolved uniformly by `assemble()`: separators before and after an empty group are swallowed, adjacent separators are merged, and none is left at the start or end. Callers no longer need to worry about "whether this item will actually appear".

## Why shortcut hints do not go through `useMenuShortcut`

That hook reads the **shortcut registry**, whereas the editing keys in this menu (Ctrl+B/I/E, Ctrl+Z, Ctrl+C/X/V/A) are all the own keymap of ProseMirror / StarterKit, are not in the registry, and cannot be rebound. If the registry's same-named `edit.undo` / `clip.copy` were read, once the user rebinds those two the menu would show a key that **does nothing when pressed in the notebook**. So only the editor's real key bindings are declared here, rendered with the app's only formatter `formatKeybinding` (which handles the ⌘ / Ctrl platform difference), without writing a second concatenation.
