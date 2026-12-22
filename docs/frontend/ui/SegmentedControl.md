# SegmentedControl.tsx

Source: `frontend/src/ui/SegmentedControl.tsx`

Segmented control primitive — a compact control for "pick one from a group of mutually exclusive options".

## Why it must exist

Previously the same control had **two visual languages**: ExportAudioDialog / QuickClipExportDialog used Radix `SegmentedControl` (grey active block), while the appearance settings panel hand-wrote an accent-active segmented control — in one app "selected" looked two ways. The root cause was the lack of a primitive, so authors could only each find their own way.

## The active state uses --qt-accent

Same origin as the primary of `AppButton` (`var(--accent-9)`): "active" and "primary action" both mean "currently in effect", and the colour system should not give a second answer.

## Keyboard

`role="radiogroup"` + roving tabindex: the whole group takes only one Tab stop (the active item), and arrow keys move cyclically within the group and select directly — the same convention as DockTabBar / menus, and it also makes the global shortcut dispatcher automatically yield arrow keys.

## Width

The container defaults to `inline-flex` (follows content, the tab scenario); pass `fill` to make it fill the form row (the export format scenario), with the segments dividing the container equally.

## SoulWindow migration

The appearance comes from SoulWindow's `.ds-segmented-switch` / `.ds-segmented-btn.win-button` (a connected button group, with the active segment highlighted by `.active`). `fill` corresponds to `.ds-segmented-switch--fill`. The `md` size only adds height at the app layer.
