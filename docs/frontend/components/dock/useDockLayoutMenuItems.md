# useDockLayoutMenuItems.ts

Source: `frontend/src/components/dock/useDockLayoutMenuItems.ts`

The "Window / Layout" submenu inside the "View" menu (item data).

Split into its own module rather than stuffing the items into `MenuBar`: the menu items need to read a batch of dock state (panel list, presets, whether maximized), while `MenuBar` already uses narrow `shallowEqual` subscriptions to avoid being dragged into re-renders by the 33Hz playback polling. Keeping these subscriptions in a separate module means `MenuBar`'s subscription surface does not grow with new features.

## Subscription shape

Subscribe only to the single reference `state.dock.layout`; everything else (panel list, preset names) is derived inside the module. If they were written into a selector, each call would return a new array, and `useSyncExternalStore` would re-render repeatedly because of an unstable snapshot. The layout object's reference changes only when it truly changes, so "subscribe to the layout + derive in place" is the only correct shape here.

## Why it produces item data and not JSX

There is only one menu surface (`.hs-menu`) and items have only one rendering path. If made a component they could only render as Radix `DropdownMenu.Sub`, so the single "View" menu would mix two item sources — keyboard, scrolling and check semantics would each have to be written twice.

## Why it is two files separate from the dialog host

The dialog is a resident component, while this module only exports a hook. Mixing them in one file would break React Fast Refresh's "file only exports components" convention (eslint `react-refresh/only-export-components` would block it) — the same reason `dockLayoutDialogBridge` was moved out of `DockLayoutMenu.tsx`.

All actions go through `dockApi`, sharing one implementation with shortcuts and toolbar buttons — divergences such as "the menu can do it but the shortcut can't" structurally cannot occur.
