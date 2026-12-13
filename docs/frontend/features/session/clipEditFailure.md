# clipEditFailure.ts

Source: `frontend/src/features/session/clipEditFailure.ts`

Clip-edit failure classification: distinguishes "the backend is converging by itself" from "the user must act".

## Why classification is needed

Previously the `.rejected` of `setClipStateRemote` / `setClipsStateBulkRemote` always set the state to `"Clip edit rejected"` ("音频块编辑被拒绝"), and every failure mode took the same path — including the **transient** "host still catching up with geometry/media" (the backend retries and converges by itself; the user needs to do nothing). As a result the user was reported an error on every edit, even though the edit actually took effect.

## Why match on message text and not have the backend give a code

These strings are produced by the backend at the host callback boundary and are an existing stable contract (each pinned by a test).

## Why the input is a structure and not a string (the root cause of a real defect)

Previously callers passed `action.error.message` — but that is the **generic wrapper text** of Tauri/plugin (`Backend invoke failed: plugin:set_clip_state`); the backend original is in `cause`, and `kind` / `code` are dropped in RTK's `miniSerializeError` (which copies only the four string properties name/message/stack/code). So the whitelist **never matched any entry**, and every failure was judged permanent — what users saw was exactly "the edit clearly took effect, yet it reports that the audio block edit was rejected". Now the input carries the backend original (`detail`) and the protocol classification (`kind`), so the whitelist truly takes effect.

## The default must lean "permanent"

Unknown text is judged `permanent`: better to report one more visible error than to silently swallow a failure that really needs handling.
