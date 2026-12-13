# SessionUnavailable.tsx

Source: `frontend/src/features/ara/SessionUnavailable.tsx`

Plugin session unavailable: a full-page notice.

## Why a whole page and not a status-bar chip

When the session is already terminal **before startup** (the host never connected this plugin to ARA), the UI used to mount normally and then every batch of initialization commands failed at once. Measured on Cubase: 15 `Invoke failed` entries in the log within that one second. The user saw an empty timeline plus an error that flashed by in the status bar; they knew neither what happened nor what to do next.

Now a liveness probe runs **before** mounting the App (see `mount.tsx`), and a terminal state renders this page directly: an understandable explanation plus one actionable next step (open the log directory). As a side effect those 15 log entries collapse into 1.

## Why branch on protocol code, not parse error text

Same discipline as `pluginHost.ts` / `sessionGate.ts`. The code is a protocol promise (append-only, never changed); the text is for display only. When an old backend sends no code, fall back to the generic "session has ended" explanation; it is accurate for "really closed".

## Why `AppButton` and a native `<span>` instead of Radix `Button`/`Text`

`src/ui/araConformanceGates.test.ts` and `src/ui/typography.test.ts` are two ratchet gates: the number of files using Radix form primitives directly has an upper limit, and `<Text>` is forbidden everywhere outside `src/ui`. Typography uses the `hs-type-*` role classes (the same set as `HostAudioNotice`).
