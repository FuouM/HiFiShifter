# dockPanel.ts

Source: `frontend/src/features/dock/dockPanel.ts`

Derived properties of a panel (container form).

## Why panels are not registered in `panelRegistry`

Every entry in the registry carries a component and static declarations (`detachable`, etc.), while a panel is **derived** in both respects: what it renders is not a component but its own tree, and whether it can be detached into its own window depends on all of its child forms. Putting it in the registry would require adding "dynamic fields" to the registry, burdening the simplest extension point with layout-related complexity. So a panel uses a reserved id (`DOCK_PANEL_FORM`) + the path derived by this module; `synthesizePanelDefinition` wraps the derived result into an ordinary `PanelDefinition`, so existing consumers (floating title bar, detached-window command) use it with zero changes.

Everything is a pure function: layout in → verdict out. No Redux, no DOM, no React — the same unit-testable discipline as `dockTree`.
