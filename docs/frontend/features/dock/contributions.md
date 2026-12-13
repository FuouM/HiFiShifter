# contributions.ts

Source: `frontend/src/features/dock/contributions.ts`

Contribution-point registry — extensions can add entries to the host chrome.

## Why it is needed

When reviewed, the only place a third party can touch the chrome is **the Window menu** (that path is data-driven: `listPanelEntries` iterates the registry). Everything else is hard-coded: `ActionBar` hard-writes `PANEL_FILE_BROWSER` / `PANEL_NOTEBOOK` / `PANEL_UNDO_HISTORY`, `DockTabMenu` is a fixed item set, the menu bar has 187 hand-written items. So a third-party panel is **registered but has nowhere to click** — the user can only find it in the Window menu.

This module provides three contribution points **isomorphic** to `panelRegistry` (Map + version number + subscription). Reusing the same shape is intentional: that mechanism already ran in production for panel registration and proved usable, so there is no need to invent another one for contribution points.

## Key difference from panel registration: scope

Panels are global singletons, while a contribution usually belongs to a panel ("my panel's toolbar button") or a context ("clip context menu"). So every entry carries a `scope` field and the host fetches by scope.

## Why no permissions here

This round introduces no permission model (see plan §3.5 E9). But every contribution is registered through this module, so connecting a permission layer later only needs a filter added in this one file, without changing each host.
