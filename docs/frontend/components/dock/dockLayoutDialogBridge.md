# dockLayoutDialogBridge.ts

Source: `frontend/src/components/dock/dockLayoutDialogBridge.ts`

Communication bridge: "Layout" menu → dialog host.

## Why a separate file

Submenus unmount when the menu closes and cannot hold the dialog's open state; lifting the state to `MenuBar` would leak dock-UI details into the menu bar. So a module-level single-value bridge is used here: menu items set it, the resident host (`DockLayoutDialogs`) subscribes. The snapshot is a primitive value, so `useSyncExternalStore` does not jitter.

## Why it was moved out of `DockLayoutMenu.tsx`

That file only exports components; additionally exporting a plain function would break React Fast Refresh's "file only exports components" convention (eslint `react-refresh/only-export-components` would block it). The mobile drawer needs `openDockLayoutSettingsDialog`, so this shared state lives here — both sides reference **the same module instance**, so the open state exists only once.
