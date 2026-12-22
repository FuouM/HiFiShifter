# DockFloatingLayer.tsx

Source: `frontend/src/components/dock/DockFloatingLayer.tsx`

Floating layer: windows that float above the main UI.

## Why floating windows are not independent OS windows by default

A real `WebviewWindow` is a separate JS context and does not share Redux / Context / theme (this is exactly why detached windows are a separate JS context). To make the timeline or the parameter editor work in a detached window, a state bridge would have to be rebuilt for every panel — and those two panels are the heaviest part of this app. A portal overlay inside the main window shares everything, and because the host is the same DOM node (see `panelHostRegistry`), switching dock ⇄ float costs nothing.

Cost: a floating window cannot be dragged onto a second monitor. This is a deliberate trade-off — when crossing screens is needed, drag the whole main window over; `floatMode: "osWindow"` will be added once the state bridge matures.
