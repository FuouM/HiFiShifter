# dockApi.ts

Source: `frontend/src/features/dock/dockApi.ts`

The imperative API of the docking system.

## Why a separate layer

Menus, shortcuts, toolbar buttons, and the future public plugin API need actions like "open the notebook", "float the current form", "apply the mixing layout" — not the shape of Redux actions. Collecting them here has three benefits:

1. Menus and shortcuts share the same behavior, so divergences like "the menu can do it but the shortcut cannot" do not appear;
2. Multi-step actions are expressed as functions (e.g. "maximize" must remember the original tree), with no need to stuff temporary fields into the reducer;
3. When an API is opened up later, these very functions are what gets exposed — the implementation does not need another change for the API.

All functions accept `dispatch` / `getState` instead of importing the store themselves, which eases testing and reuse (for example in a scenario not mounted to the main store).
