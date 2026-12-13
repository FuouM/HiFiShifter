# liveEditFlag.ts

Source: `frontend/src/components/layout/pianoRoll/liveEditFlag.ts`

The parameter editor's "stroke in progress" flag (with a **true→false edge callback**).

## Why not a plain `useRef(false)`

This flag has two consumer contracts:

1. **Read**: `usePianoRollData` / `useLoudnessCurves` read it before a fetch **lands**, to decide whether to defer this response (replacing `paramView` or the loudness snapshot during a stroke would interrupt the stroke);
2. **Write**: a dozen-plus gesture teardown branches in `usePianoRollInteractions` set it back to `false` (pointerup, pointercancel, each tool's own abort path).

The deferral of contract 1 must be re-triggered at **every** teardown of contract 2 — missing any one leaves the curve stuck on old data until the next trigger recovers it. Treating "remember to call the refetch at a dozen-plus places" as a manual convention will sooner or later miss one.

So the flag is made a **controlled property** here: any write of `current = false` automatically triggers one `onEnd`. The refetch logic is registered once, and how many teardown points exist no longer matters — the invariant is folded into the write itself.

## Why the callback comes after the write

Set the value first, then call back: if code in the refetch chain triggered by `onEnd` reads this flag back, it should see the new "ended" value, not the about-to-expire old value.
