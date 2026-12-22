# useMenuShortcut.ts

Source: `frontend/src/ui/useMenuShortcut.ts`

The shortcut label on the right side of menu items — the app's **only** way of obtaining it.

## Why it must be shared

The three lines "read the current binding → format into readable text" were previously written in two places (a private hook in `EditContextMenu`, three inline selectors in `TrackList`), and the menu bar (`MenuBar.shortcutLabel`) is a third copy. Three implementations mean three paths that drift separately: the timeline menus that switched to `AppContextMenu` lost the whole `shortcut` information precisely because they "just filled in the label in passing" — in the same context-menu family, the clip menu had shortcuts and the track-area menu did not, and the user saw two specs of the same kind of menu.

## Contract

Unbound (`__none__`) returns `undefined`, and callers **do not render** that column accordingly (the primitive reserves no space when `shortcut` is empty). This matches the `MenuBar` convention: an empty binding shown as `—` would be misread as "this key is the dash".

## When one action has several keys bound, all are shown

If the user bound two keys, the menu must let them see both — showing only the primary binding would make them think the alternate key did not take effect. Multiple texts are joined with `;` (see `formatKeybindingList`).
