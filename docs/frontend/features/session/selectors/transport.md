# transport.ts

Source: `frontend/src/features/session/selectors/transport.ts`

The **single** criterion for "is host time moving right now".

## Why it must be converged into one function

Previously the whole repo had **three places with three formulas** (`TimelineTransportBridge`, `usePianoRollPanelModel`, `TrackList`), each writing `isPlaying || positionAdvancing` on its own. They happen to diverge in the "position frozen" scenario — which is exactly what the user reported as "after stop the cursor still goes a little further forward".

## Why `isPlaying` alone is not enough

The backend's `isPlaying` used to be a **latch that never expires**: when VEGAS stops playing it simply stops calling `process()` and sends no block with `kPlaying=0`, so it stays true forever and the visual interpolation extrapolates unboundedly at 1x. The backend now gives the playing position a lifetime (`block_playing_ttl_ms`), and the frontend still adds a layer based on reading age — it goes wrong only if **two independent places are both wrong**.

## Why a missing age counts as "fresh"

No age field means an old backend or a test fixture; then it falls back to the original criterion (only `isPlaying`), with behavior identical to before the change, and normal playback is not misjudged as stopped.
