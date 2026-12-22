# DetachedRoot.tsx

Source: `frontend/src/components/dock/DetachedRoot.tsx`

Root component of a detached window: renders **one** panel that was pulled out.

## Why the component map cannot be hardcoded by id

This used to be a `switch (panelId)` that only knew the three built-in panels, with `default` returning `null`. Consequence: any panel using the registry's `component` channel (the only channel available to third-party panels) would **silently render blank** after being dragged out into a detached window, even if it declared `detachable` — not even a "panel unavailable" message. `PanelDefinition.detachable` is a public field, so this promised something that could not be delivered.

Now it queries the registry: `getPanel(panelId)?.component`. The three self-contained built-in panels also go through the same channel (see `registerBuiltinPanels`), so this branch has real use cases.

## Why a detached window registers panels itself

A detached window is a separate JS context; the module-level `registerBuiltinPanels()` in `App.tsx` is not executed there. So `detachedMain.tsx` must register once as well. Both calls are idempotent (`registerPanel` overwrites on the same id).

## Why wait for the snapshot first

Panels read Redux state (project, clipboard, file browser directory…). Rendering before the snapshot arrives would read empty state (for example the notebook would think the project has no notes). So a line "connecting to main window" is shown first, and the panel is mounted only after the state is in place — the panel's first render is therefore the full state.
