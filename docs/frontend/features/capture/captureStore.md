# captureStore.ts

Source: `frontend/src/features/capture/captureStore.ts`

The **single** pull point for Capture state.

## Why one shared store and not separate `useState`s

Capture now has two consumers: the recording control on the transport bar (main entry) and the "Capture settings and diagnostics" panel. Pulling separately would run the same 200 ms poll twice (every round trip of the plugin webview goes through the host message loop), and the two readings would be **one frame apart** — a control showing "recording" while the panel shows "recorded" is something users take for a bug.

## Why polling

Recording progress changes every 100 ms and the host does not push; the backend `capture_status` does not take the render lock, so the cost is only an integer read.

## Why the subscription criterion is reference equality

The poll produces a new object every 200 ms. `useSyncExternalStore` decides whether to re-render by whether the returned value is equal, so the old reference must be kept when the content has not changed — otherwise the whole transport bar re-renders every 200 ms.
