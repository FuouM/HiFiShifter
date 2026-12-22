# event_names.rs

Source: `backend/hifishifter-kernel/src/event_names.rs`

The names of the events the backends emit to the UI, as one table.

## Why a table

Event names are bare strings on both sides: `app.emit("track_meter", ...)`, the plugin's
view-event push, `events().emit("pitch_orig_updated", ...)` in the kernel, and
`listen("track_meter", ...)` / `useHostEvent(...)` in the frontend. A rename compiles and
silently stops delivery. The table is the list a backend has to emit for the frontend to
work, which is what a TypeScript backend needs to implement.

## How it is kept true

- `tests/fixtures/event-names.txt` is the golden list. A unit test pins `ALL` to it; the
  frontend's `services/ipc/events.ts` (`BACKEND_EVENTS`) is pinned to it by
  `events.contract.test.ts`, which also checks that every frontend listener uses a name from
  the list.
- `scripts/checks/check-event-wiring.py` checks that every listened name is emitted somewhere
  in the backend, that every listened name is in the table, and that every name in the table is
  still emitted (the table file itself does not count).

Emit sites keep their string literals for now; the table records which backend emits each name.
