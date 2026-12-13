# fileBrowserMenu.ts

Source: `frontend/src/features/fileBrowser/fileBrowserMenu.ts`

The **structure** of the file browser's context menu (pure function, does not render).

## Why the menu is split out

The menu content depends on "what was clicked" (directory / audio / MIDI / project / multi-selection / blank area) and "where we are" (the computer virtual layer / search mode / whether auditioning). Leaving these decisions in the panel component means they can only be tested by rendering the whole panel — and the panel depends on Redux, Tauri and AudioContext. Extracted as a pure function "given a target and a context, return an array of menu items", every dispatch rule can be unit-tested directly (see `fileBrowserMenu.test.ts`).

## Why flat + `heading` and not submenus

The items API of `AppContextMenu` does not support nested submenus (`AppSubMenu` is another component for hand-written JSX menus). `AppMenuItemSpec` comes with `heading` (a non-selectable group subtitle), made exactly for "sections inside a flat menu". Using it expresses the same thing as submenus without changing the menu primitive.
