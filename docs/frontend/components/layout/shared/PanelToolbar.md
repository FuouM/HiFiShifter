# PanelToolbar.tsx

Source: `frontend/src/components/layout/shared/PanelToolbar.tsx`

Panel toolbar primitive — the **only** shared appearance definition of a panel header.

## Why it is needed

`File browser` and `Notebook` each hand-wrote their own header: one used Radix `Text size="2"` + `IconButton` + `h-8`, the other used a native `span text-qt-xs` + emoji glyphs + `py-1.5`. The result was one large and one small, one bold and one thin, icons mixed with emoji, visibly uncoordinated on the same screen. With the metrics in one primitive, "do they look like one family" no longer depends on each panel author's discipline.

## Why there is no title slot

The title and close belong to the **window frame** (the tab row when docked, the floating title bar when floating, the OS title bar when detached), not to the panel. Drawing them again in the panel would mean three duplicates. So this component only carries **the panel's own function buttons** — things the frame cannot possibly know (open directory / refresh / rich-text–source–split switch / attachments / settings).
