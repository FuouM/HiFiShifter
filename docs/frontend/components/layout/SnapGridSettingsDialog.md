# SnapGridSettingsDialog.tsx

Source: `frontend/src/components/layout/SnapGridSettingsDialog.tsx`

Snap / grid settings.

## Why the structure was rewritten

The previous version had 25 rows crammed in one long scroll (content 1175px, viewport 492px, about 2.4 screens), and:

- section titles at 12px/700 were **smaller** than the 14px checkbox rows they governed, so there were no waypoints when scrolling;
- two kinds of labels in the same form: `AppField` at 11px muted, bare checkbox rows at 14px;
- 3 dropdowns, 4 number fields and 1 slider **all could not be adjusted with the wheel**;
- 5 Radix `Separator`s (the fourth way of drawing separators in the repo);
- the matrix area used inline 130/90 pixel widths, misaligned with the label column.

Now: five `AppFormSection` groups (section titles 13px/600, layering by weight and whitespace), boolean rows uniformly `AppSwitchRow`, value controls uniformly through the capability-layer primitives (wheel and fine adjustment built in), matrix columns as wide as the label column of `AppField`.

## Why no tabs

The settings are interrelated (the "independent snap spacing" switch decides whether the spacing dropdown below makes sense), and tabs would hide the context. Scanning is solved with groups + whitespace, not with navigation.
