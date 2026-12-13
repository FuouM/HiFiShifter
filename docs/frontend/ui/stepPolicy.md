# stepPolicy.ts

Source: `frontend/src/ui/stepPolicy.ts`

Step policy — the **only** source of step values for wheel / arrow-key value adjustment.

## Why it is needed

The audit found the same concept having different steps in different controls: BPM is 1/0.1 in `ActionBar` / `TempoMapRulerRow` / `ClipRateEditorDialog`, but the BPM in `MidiTrackSelectDialog` has no fine adjustment; sliders have `step={1}` while the wheel's coarse step is 5 (dragging and the wheel feel inconsistent).

The root cause is the same as in the typography round: each author picks their own number. Here the step is fixed by **unit semantics**, and a control only says "this is BPM", not "scroll 1 each time".

## Why coarse/fine are given as a pair

The semantics of the fine-adjust modifier key (default Ctrl) is "one level finer"; if it were implemented only in a few controls, the user's Ctrl+wheel behaviour would work only sometimes. Defining them as a pair makes "whether fine adjustment exists" no longer optional.
