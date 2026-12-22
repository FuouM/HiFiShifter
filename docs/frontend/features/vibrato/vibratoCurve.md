# vibratoCurve.ts

Source: `frontend/src/features/vibrato/vibratoCurve.ts`

Vibrato curve generation kernel.

## Relation to the existing implementation

The signature and return shape follow `buildVibratoDense` (`{ minF, maxF, dense }`), so it can be plugged straight into `applyDenseToLiveEdit`, and callers need not rewrite the write path.

## Two defects fixed by this file

1. **Rate is no longer "cycles per whole segment".** In the historical implementation `t` was normalized progress 0..1, so the `f` in `sin(2π·f·t)` was "how many cycles in the whole segment" — the longer the same vibrato was dragged, the slower it sounded (dragging 0.2 s gave 15 Hz, dragging 1 s gave 3 Hz). Here it becomes **phase accumulated per second**:

    ```
    φ[i] = φ[i-1] + 2π · f(t) · framePeriodMs / 1000
    ```

    It must accumulate and cannot be written as `sin(2π·f(t)·t)` — with a varying rate the latter produces phase jumps, which sound like periodic "clicks".

2. **Multiplicative parameters no longer use additive modulation.** `dyn` / `volume` / `breath_gain` are all gains; under multiplicative modulation `base = 0` stays `0`, and silent frames are not lifted. For the decision see `vibratoDepth.ts`.
