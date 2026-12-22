# SearchSettingsDialog.tsx

Source: `frontend/src/components/layout/SearchSettingsDialog.tsx`

Search and matching settings.

## Why a standalone dialog

These settings apply simultaneously to the file browser, quick search, the shortcuts panel and the font list — they belong to no **single** panel, so they are not hung on one panel's settings page but are global settings at the same level as "Snap/Grid settings" and "Time display settings": one entry in the options menu, opening a small dialog.

## Why "Off" and "Smart/Fuzzy" share one dropdown

Internally there really are two fields (the `translit` master switch + `mode` strictness), but in the user's mind there are only three levels: "Off / Smart / Fuzzy". After merging: choosing "Off" only turns off the master switch and keeps `mode` as it was; when turned on again it returns to the user's last strictness — which answers "should Off clear `mode`?" better than splitting the two into two controls.
