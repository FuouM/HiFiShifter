# AppearanceSettingsPanel.tsx

Source: `frontend/src/components/layout/AppearanceSettingsPanel.tsx`

Appearance settings panel.

## Why it changed from a separate OS window to a dock panel

It used to be a standalone Tauri window (`appearance.html` + its own React root), so it fell entirely outside the UI system: its own 15px title, home-made button classes (11px text, `bg-qt-highlight`), while dialog titles are 20px and buttons are 32px `--qt-accent`. It was the **only** file in the whole repo that still had home-made button classes.

Now it reuses the dock mechanism and declares:

- `openAsFloating: { anchor: "center" }` — by default floats out at the **center** of the main window (not the bottom-right corner: it is not an auxiliary panel for a "glance" but the main focus for the next while);
- `dockable: false` — it can be dragged but cannot be docked. Weaving a settings UI into the working layout to occupy a cell is meaningless and pollutes the layout the user arranged;
- `excludeFromWindowMenu: true` — it does not appear in "View → Window". That menu lists working panels toggled in daily use; mixing in a low-frequency settings entry would only dilute the frequently used items.

## Why Tauri events are no longer needed

The main window and the panel are now **the same React tree**, and `AppThemeProvider` is the same instance: preview modifies it directly, apply persists directly. The `appearance-preview / -applied / -reverted` events existed for cross-window communication; with cross-window gone, the events have no reason to exist.
