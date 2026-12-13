# Field.tsx

Source: `frontend/src/ui/Field.tsx`

Form row primitive — the only layout source of "label + control" in settings-type UIs.

## Why it is needed

The audit found **12 different magic values** for settings-row label widths (40 / 72 / 80 / 96 / 100 / 108 / 110 / 112 / 118 / 120 / 132 / 220), and the same concept declared as **3 independent constants**: `DockLayoutSettingsDialog.LABEL_STYLE = 118`, `NotebookDialogs.SETTING_LABEL_STYLE = 132`, and three inline 118s in `TimelineDisplaySettingsDialog`.

Worse, these constants were held together by "following the same layout convention", and a code comment itself admitted: "consistency relies on following the same convention, not on each tuning their own". A convention is not a mechanism — when the 13th author writes 119 nothing will stop them.

Now label width has only three tiers, **distributed uniformly by the form container**: all rows in one form are naturally aligned, and each row's author does not need to (and cannot) express a width.
