# ipc/

Source: `frontend/src/services/ipc/` (`registry.ts`, `transport.ts`, `transport.plugin.ts`, `transport.tauri.ts`, `transport.mock.ts`, `errors.ts`, `events.ts`, `envelope.ts`), entry point `frontend/src/services/invoke.ts`.

The IPC layer: every command the frontend may send, and the backends that can carry it.

## Registry

`registry.ts` holds one table, `COMMANDS`: command name → argument builder. A builder turns the call site's positional arguments into the named arguments Tauri and the plugin bridge expect; `noArgs` marks a command sent with an empty object. `CommandName` is derived from the table, so `invoke()` only accepts registered names and a misspelled name fails typecheck.

`buildTauriArgs(method, args)` reads the table and returns `{ __unwired: true }` for an unknown name; transports refuse such calls when they carry arguments, which is what keeps "optimistic update applied, backend call never arrived" from coming back.

Gates that read the table as text: `scripts/checks/check-command-gating.py`, `check-command-args.py`, `check-history-commands.py` (via `scripts/checks/_command_registry.py`). The source format they rely on is described at the top of `registry.ts`. `invoke.wiring.test.ts` imports the table directly.

## Transports

`invoke()` picks the first transport present: the plugin bridge (`transport.plugin.ts`, with the session terminal gate), Tauri (`transport.tauri.ts`), then the dev mock (`transport.mock.ts`, installed by `dev/mockBackend.ts` under `?mock=1`). With none, it rejects at once with `BackendInvokeError` mode `none`.

The mock transport checks every call against the registry before calling the fake handler, and fake handlers are typed by `CommandName`, so registry drift fails typecheck and `transport.mock.test.ts`. A TypeScript backend would be one more transport behind the same registry.

The old pywebview transport is gone; it only served the mock.

## Errors

`errors.ts`: `BackendInvokeError` (mode, method, args, `kind` terminal/transient, plugin protocol `code`), `backendDetail`, `invokeErrorKind`, `invokeErrorCode`. `invoke.ts` re-exports them so existing imports are unchanged.

## Event names

`events.ts`: `BACKEND_EVENTS`, the events the backends emit to the UI, mirrored by `hifishifter_kernel::event_names` (see [event_names.md](../../backend/hifishifter-kernel/event_names.md)). Both are pinned to `backend/hifishifter-kernel/tests/fixtures/event-names.txt`; `events.contract.test.ts` also checks that every listener uses a name from the table.

## Envelopes and golden payloads

`envelope.ts`: `Envelope<T>` (`{ ok: true, ...T }` or `{ ok: false, error }`), `isOk`, `failureCode`; the Rust side is `hifishifter_kernel::envelope` (see [envelope.md](../../backend/hifishifter-kernel/envelope.md)).

`payloadFixtures.contract.test.ts` reads the kernel's golden payloads (`backend/hifishifter-kernel/tests/fixtures/ipc/`: timeline state, playback state, envelopes) and checks every object against `TimelineResult`, `TimelineTrack`, `TimelineClip`, `TimelineClipTake`, `TempoPointPayload` and `PlaybackStateResult`. Its key tables are typed `KeySpec<T>`, so a field added to or removed from a type without updating the table fails typecheck.

`src/utils/tempoMap/tempoMap.parity.test.ts` does the same for tempo-map math against `backend/hifishifter-kernel/tests/fixtures/tempo-map-parity.json` (see [tempo_integration.md](../../backend/hifishifter-kernel/tempo_integration.md)).
