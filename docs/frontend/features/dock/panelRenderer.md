# panelRenderer.ts

Source: `frontend/src/features/dock/panelRenderer.ts`

Panel render-function registry — decouples "panel definition" from the source of panel props.

## The problem to solve

The timeline panel needs about thirty props (the whole state of the MIDI import dialog, various callbacks), and all of that state lives in `App.tsx`. Moving it into the registry definition would turn the registry into a second copy of App state; passing it through Context would require maintaining a memo with a huge, easily stale dependency list.

## Approach

The registry only manages **metadata** (title, default size, drop target); the actual rendering is left to the closures registered here — written by `App.tsx` on every render, so the closures naturally capture the latest props. App remains the single owner of that state, and the docking system is only responsible for "where to put it".

## Why writes need no subscription notification

Writes happen during App's render, while reads happen in a child component (`DockPanelHosts`) later in the same render pass. React guarantees the parent renders first, so what is read is certainly this pass's new value. Adding a subscription would instead trigger extra renders during rendering.
