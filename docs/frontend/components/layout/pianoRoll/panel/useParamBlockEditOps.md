# useParamBlockEditOps.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useParamBlockEditOps.ts`

The **edit command family** of parameter blocks (ParamBlock): group / ungroup / create / delete / restore deleted / apply split result / split by position / split by playhead / GAME interval restore.

## Why a separate hook

These commands used to be inlined in the 7.2k-line assembly body of `usePianoRollPanelModel` (about 600 lines). They are **one-shot user commands** (triggered by menu / shortcut, persisted once written), with no intersection with the gestures' per-frame state machine — all dependencies can be injected through a single deps object, making them the family with the cleanest boundary in the assembly body (corresponding to the "commit transaction / persistence" side of the param-blocks.md layering).

## Why ref wiring stays in the model

The gesture layer needs to access these commands stably through `xxxRef` (not rebinding with renders), so the `useLatestRefValue` wiring stays in the model right after the call site — semantics identical to before the split.

Function bodies were moved mechanically from the model — zero behavior change.
