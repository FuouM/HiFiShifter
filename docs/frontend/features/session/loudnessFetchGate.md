# loudnessFetchGate.ts

Source: `frontend/src/features/session/loudnessFetchGate.ts`

The "commit-time gate" for loudness snapshot fetching.

## Why it is needed

The parameter editor waveform draws the audible result: source peak × clip gain × fades × volume(t) × dyn gain(t), where dyn gain = target level / original baseline, and both the baseline and the user curve are assembled by the backend per clip geometry. When a timeline "stretch / shorten" is committed, the backend does two things:

1. Write the new geometry (setClipsStateBulkRemote);
2. Resample the parameter lines locked to that track to the new range (stretchLinkedParams).

The fulfilled handler of step 1 necessarily calls applyTimelineState() ⇒ paramsEpoch++ ⇒ useLoudnessCurves immediately starts a fetch. That fetch happens before step 2 and brings back a self-contradictory combination: "baseline of the new geometry × user curve of the old range".

## Cross-window

The state lives in interaction.loudnessFetchHeld and is replicated to satellite windows through detachBridge. The `held` in this module is a **derived cache**: the store subscriber calls syncLoudnessFetchGate after every state change; hold/release only dispatch actions. This way useLoudnessCurves can still read it synchronously at non-React moments such as Promise callbacks / flushPending.

## Contract

- Every holdLoudnessFetch must be paired with releaseLoudnessFetch in `finally` — a missed release stalls fetching permanently.
- A release must be followed immediately by a bumpParamsEpoch() (or an equivalent fetch trigger).
