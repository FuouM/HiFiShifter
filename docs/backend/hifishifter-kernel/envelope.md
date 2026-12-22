# envelope.rs

Source: `backend/hifishifter-kernel/src/envelope.rs`

Builders for the `{ok, ...}` reply envelope of IPC commands.

## The contract

- success: `{"ok": true, ...fields}` (`envelope::ok(fields)`);
- failure: `{"ok": false, "error": "<code>"}` with an [`ErrorCode`](error_code.md) string
  (`envelope::failure(code)`, same as `ErrorCode::failure`).

The frontend mirror is `services/ipc/envelope.ts` (`Envelope<T>`, `isOk`, `failureCode`).
Both are pinned by `tests/fixtures/ipc/envelopes.json`, written by the kernel test
`tests/ipc_payload_golden.rs` and read by the frontend's `payloadFixtures.contract.test.ts`.

## Golden payloads

The same test pins `tests/fixtures/ipc/timeline_state.json` (`get_timeline_state` for the
`v8-current` project fixture plus a two-point tempo map) and `playback_state.json`. The
frontend test checks every object in them against its TypeScript types: every field the
backend sends must be declared, every required field must be present. Regenerate with
`HFS_UPDATE_IPC_GOLDENS=1 cargo test -p hifishifter-kernel --test ipc_payload_golden` and update
the frontend types in the same change.

Older replies that put other fields beside `ok: false` (`reason`, `canceled`, `code`) are not
failures in this sense and keep their own shapes; existing commands are not rewritten to the
helpers.
