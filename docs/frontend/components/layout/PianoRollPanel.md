# PianoRollPanel.tsx

Source: `frontend/src/components/layout/PianoRollPanel.tsx`

Parameter editor panel (assembly layer).

## Why this file is only about thirty lines

Before 2026-10 the panel was a single file of about 9600 lines. Now it only does three things: start the model, lay out the outer frame, and place the three views. To find specific logic:

- state / derived values / callbacks → `pianoRoll/panel/usePianoRollPanelModel.tsx`
- toolbar (pills / algorithm / reference track) → `pianoRoll/panel/ParamToolbar.tsx`
- ruler + piano-roll canvas + scrollbars → `pianoRoll/panel/EditorArea.tsx`
- overlays and modals → `pianoRoll/panel/PanelOverlays.tsx`

★ `React.memo` is not a "casually added performance optimization" but **part of the contract**: this component is rendered by `App.tsx` through the closure `setPanelRenderer(PANEL_PARAM_EDITOR, (form) => <PianoRollPanel .../>)`, and `DockPanelHosts`'s `PanelMount` **calls that closure directly** with no memo boundary — so every time `AppInner` re-renders, this re-renders too (the element is newly created, but the props are just one stable string, so memo's shallow comparison catches exactly that).

## Why memo cannot be added to `PanelMount` instead

That would also freeze the timeline panel — its render closure captures about thirty props of `App.tsx` (see the design notes of `panelRenderer.ts`), and freezing means those props stop updating. This component's props are only one stable id, so memo is safe.
