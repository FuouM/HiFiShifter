# useMenuKeyboard.ts

Source: `frontend/src/ui/useMenuKeyboard.ts`

Arrow-key navigation for popup menus.

## Why it is needed

This repo's menus are implemented in two families: `AppContextMenu` (a declarative item list, with arrow keys, Home/End and Enter activation built in) and **focus-navigated** surfaces (`AppAnchoredMenu`, the sub-panels of `AppSubMenu`, and several hand-written menus). The latter previously handled only Escape — that is, they declared `role="menu"` / `role="menuitem"` but did not implement the menu keyboard contract: arrow keys did nothing, Home/End did nothing, and keyboard users could only walk through with Tab one by one.

## Aligned with `AppContextMenu`'s behaviour

The semantics are exactly the same: arrow keys cycle among items, Home/End go to the ends, PageUp/PageDown jump a page, typing jumps to an item, and Enter/Space are handled natively by `<button>`. The difference is only that here **focus** represents the current item (the items of hand-written menus are real `<button>`s anyway and can be focused), whereas `AppContextMenu` uses `activeIndex`. To the user the two are the same feel — and now even details like "type to jump to an item" are consistent.

## Why listen on document and not on the container

A context menu is "opened by right-click, with focus still on the clicked element" — focus is not inside the menu at all, so listening on the container would not receive the first arrow key. This is the same reason as the capture-phase document listener of `AppContextMenu`.
