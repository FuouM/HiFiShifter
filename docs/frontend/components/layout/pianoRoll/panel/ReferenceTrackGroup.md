# ReferenceTrackGroup.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ReferenceTrackGroup.tsx`

Reference-track group dropdown + "Import MIDI" (shown only when the current parameter is **pitch**).

The reference-track group decides which tracks' reference pitch curves are overlaid on the canvas: the dropdown holds "all / clear / per-track checkboxes", each checkbox carries a dot in that track's stroke color, and hovering the pointer highlights that reference line (`setHoveredReferenceRootTrackId`).

## Why a separate file

This part renders only when `editParam === "pitch"`, at a fixed position to the left of the "pitch" button; when it sits inside the toolbar, "why do these buttons disappear when switching to tension" can only be answered by reading an inline ternary.

## Where the two buttons' styles come from

Both now use the design-system primitive `AppButton` (required by the gate, see "form controls use design-system primitives" in `araConformanceGates`):

- Reference-track group: `variant="soft" color="gray"` → `intent="default"` (the primitive's default is soft + gray);
- Import MIDI: `variant="soft"` with no color specified (= accent color) → `intent="primary" emphasis="soft"` (primary's base color is the accent color, and emphasis presses the solid down to a light one). Both are property-for-property identical to the pre-migration rendering, and `size="1"` corresponds to the primitive's `size="sm"`.

## Why the menu content is data rather than hand-written rows

`DropdownMenu.CheckboxItem` was once hand-written here (color dot + hover linkage). After migrating to the shared surface, the dots go to the item's `icon` column — that column is the place for "leading graphics" anyway, so the dots of the 6 tracks automatically align into one column, and the "all / clear" rows also yield and align automatically. The only reason for hand-written rows (Radix's items cannot express a dot) is gone.
