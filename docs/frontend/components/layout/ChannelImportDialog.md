# ChannelImportDialog.tsx

Source: `frontend/src/components/layout/ChannelImportDialog.tsx`

Import channel policy settings dialog.

Background: when rendering a true-stereo source, the whole processor chain runs twice, once per channel, doubling the time. A great deal of "human-sourced" material is actually mono content mixed down to stereo (both channels identical sample by sample); folding it to mono sounds the same and halves the time.

This dialog edits the **import policy** (applies to newly created Takes with no authoritative channel source: media import, VocalShifter import, upgrade of v4 and earlier projects). REAPER import/export carries its own CHANMODE and is unaffected. For already imported material, the context-menu item "scan for fake stereo" can be rerun manually.

Interaction conventions (same as other settings dialogs):

- Settings are edited as a draft and persisted only when "Save" is clicked;
- The draft is initialized only once, at the moment of "open", so that the effect re-running after saving does not clear the hint;
- Dropdowns and number inputs consistently use the `AppSelect` / `AppNumberField` primitives; wheel stepping and the "fine adjust" modifier are built into the primitives (no longer hand-written per control).
