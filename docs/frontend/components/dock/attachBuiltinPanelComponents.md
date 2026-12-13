# attachBuiltinPanelComponents.ts

Source: `frontend/src/components/dock/attachBuiltinPanelComponents.ts`

Attaches the **component implementations** of the self-contained built-in panels to the registry.

## Why it is separate from `registerBuiltinPanels`

That module only holds metadata (id / title key / default size / placement), so `dockSchema` can depend on it without pulling in the component dependency chain — unit tests of layout functions run in a node environment, and once panel components were imported through here, DOM APIs such as `localStorage` would crash pure layout tests.

This module is called only at the **render entry points**: the main window `App.tsx` and the detached window `detachedMain.tsx`. A detached window is a separate JS context and must attach once itself.

The file browser / notebook / undo history are self-contained; the parameter editor additionally has a satellite wrapper that only takes `formId` (the state of `PianoRollPanel` comes from Redux). The timeline needs about 40 props provided by `App.tsx` and can still only go through `setPanelRenderer`.
