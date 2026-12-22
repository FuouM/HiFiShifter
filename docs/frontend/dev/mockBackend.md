# mockBackend.ts

Source: `frontend/src/dev/mockBackend.ts`

mockBackend — a backend stand-in for pure-browser development mode (dev only, only when explicitly enabled).

## Main contents

Installs a fake backend as the mock transport of the IPC layer (`services/ipc/transport.mock.ts`, see [ipc.md](../services/ipc.md)): the startup path (runtime info / UI settings / timeline state / playback state) returns constructed fake project data, and every other method not explicitly implemented is backed by a Proxy returning `{ ok: true }`, so that no invoke throws and interrupts startup. `select_clip` / `select_track` have the same shape as `get_timeline_state`: all three return the full timeline snapshot and share one module-level "remembered selection" (selected clip / current track) — this is the prerequisite for reproducing defects of the kind "clicking blank space to switch tracks revives the selection from the backend snapshot".

## Purpose

The frontend of this project depends on the Tauri app or the plugin bridge; opening it directly in a browser with `npm run dev` fails with `No backend available` and cannot enter the UI, so purely frontend work such as "change rendering / tune styles" cannot be iterated quickly or verified by screenshot in the browser. This module provides a minimal usable backend stand-in so the timeline panel can render fully in the browser. Methods that are explicitly implemented must keep the **payload shape** consistent with the real backend: a stand-in returning a field-less `{ ok: true }` would make frontend branches that depend on concrete fields never fire, masking a real defect as "fixed".

## How to enable

Append `?mock=1` to the URL (`main.tsx` dynamically imports this module under dev based on that parameter).

## Relation to other modules

- Dynamically loaded by `main.tsx` (not bundled at all in production builds).
- Contract dependency: the mock transport. Each `invoke()` is first checked against the command registry (`services/ipc/registry.ts`); a command the registry does not know is rejected, not answered by the `{ ok: true }` fallback. The handler then gets the call site's **positional arguments**.
- Handlers are typed `MockHandlers` (keyed by `CommandName`), so a handler for an unregistered command fails typecheck; `ipc/transport.mock.test.ts` checks the same at runtime.
- Acceptance scripts call or swap handlers through `window.__mockApi` (the same object the transport calls).

## Boundaries

It only guarantees "the UI can come up + the timeline has content to look at"; it does not simulate real audio processing, file dialogs, or export. Unimplemented methods return `{ ok: true }`, and callers that depend on concrete fields take their own fallback branches.
