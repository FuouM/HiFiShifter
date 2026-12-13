# pluginApplyStore.ts

Source: `frontend/src/features/ara/pluginApplyStore.ts`

Module-level store for the plugin host's "auto apply" state.

## Why not `useState` in a component

This state is displayed in the **status bar**, and the status bar belongs to `AppInner`. Putting a 250 ms polling `setState` there would re-render the whole application tree (timeline, parameter editor, all panels) every 250 ms. With an external store, re-rendering is limited to the one status slice that subscribes to it. This is the same trade-off as `ParamDataLoadingChip` / `AppStatusProgressChips`.

## Why the state is a "snapshot object" and not loose getters

`useSyncExternalStore` decides "did it change" by reference equality, so `publish` **keeps the old reference** when the content is identical. In a 250 ms poll the vast majority of callbacks change nothing; without comparing, that is a pointless re-render every 250 ms.
