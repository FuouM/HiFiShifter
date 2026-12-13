# detachBridge.ts

Source: `frontend/src/features/dock/detachBridge.ts`

Cross-window state bridge — lets "a panel detached into its own window" share the same state as the main window.

## Why it is needed

One webview is one JS context: module-level singletons (the Redux store, the panel renderer registry, the panel host table) are **another copy** in the second window. A panel can therefore be rendered in only one of two places: the main window (docked or in-process floating) or an independent window — never both at once. This property simplifies the design greatly: **side effects (IPC / backend calls) are always executed by the window where the panel lives**, so there is no problem of both sides running them; only **state** needs to be shared across windows.

## Design

- The main window is **authoritative**: it holds the real store and takes the snapshot;
- A satellite window starts with its own store (the same reducers), fetches one snapshot first, and afterwards stays consistent through **action replication**: both sides broadcast the actions they dispatch, and anything received is applied with a `meta.hsRemote` mark, which the middleware uses to not send it back (preventing loops).
- Broadcasts are coalesced per animation frame: multiple actions within one frame are packed into one array, so high-frequency paths (the playback poll) do not saturate IPC.
- Non-serializable actions **skip the broadcast** (take effect only locally): better to let the other side lag briefly than to have the bridge throw and interrupt the dispatch path.

## Special note

Snapshot and broadcast go through the host event adapter. The standalone app still uses Tauri events; the plugin uses instance messages. (In unit tests and pure-browser preview) every entry point degrades to a no-op.
