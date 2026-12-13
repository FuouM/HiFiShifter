# exportProgressDisplay.ts

Source: `frontend/src/components/layout/exportProgressDisplay.ts`

Display advance of the export progress bar (pure functions + constants).

## Why a separate module

The correctness of the display advance used to depend on "event rhythm": the easing timer was built inside an effect that depends on an event-derived value; once events became dense (about every 50 ms after backend throttling) the timer was rebuilt repeatedly, the 180 ms period was never reached, and the displayed value froze. After extracting the advance rule into a pure function, the timer is only responsible for calling it **at a fixed tick**; the rule itself is unit-testable and no longer coupled to event frequency.

## Two guarantees

1. **Correctness first**: once real progress has been received, the displayed value follows it monotonically (it advances immediately when an event arrives, and the timer only interpolates between events); even if the timer stalls for any reason, the display does not drift from real progress.
2. **Monotonic non-decreasing**: the displayed value never goes back (a progress regression has no meaning in export semantics, and going back would cause visual jitter).

## Relation to other modules

- Upstream: the event callback of `ExportAudioDialog` writes the target value (a ref), and the timer calls {@link nextDisplayProgress} every {@link DISPLAY_TICK_MS}.
- Independence: pure functions, no dependency on DOM / React, directly unit-testable.
