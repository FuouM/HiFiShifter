# sessionProbe.ts

Source: `frontend/src/services/sessionProbe.ts`

Pre-mount session probe: whether the backend edit session is **already** in a terminal state.

## Why it must ask once before mounting App

When the session has already ended before startup, the App's initialization fan-out sends a dozen commands **concurrently**, each failing and each logged — measured on Cubase, 15 `Invoke failed` in that one second. The gate cannot stop them (an IPC round trip is about 200 ms, and most commands go out before the first response returns); only asking once **before** the fan-out stops them.

## Why not `ping`

`ping` only returns `link.owner().is_ok()`; it does not check whether the owner is closed and does not report the form; it cannot distinguish "session normal" from "component destroyed but route still there".

## Why `get_runtime_info` is no longer used

It goes through `editor_session()` + the actor queue. When reopening an ARA project, session creation (model loading / actor creation) can far exceed the 30 s IPC timeout, so the probe itself becomes the `Backend invoke failed: plugin:get_runtime_info` that users see. `plugin_health` is an inline command: it only reads the owner's atomic/weak references, creates no session and does not queue.
