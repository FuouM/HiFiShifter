# NumberField.tsx

Source: `frontend/src/ui/NumberField.tsx`

Number input primitive — the **only** implementation of numeric fields.

## What it builds in

The audit found that of 34 number inputs only 6 supported the wheel and only 12 supported the fine-adjust modifier key; 2 more local `NumberField`s, each written separately, had neither. Adding `onWheel` one by one treats the symptom, not the cause — the next new field would forget again.

This component builds three things in, so callers cannot omit them:

1. **Wheel stepping** (`useNonPassiveWheel`, so it does not scroll ancestor containers along);
2. **The fine-adjust modifier key** (through the coarse/fine pair of `stepPolicy`);
3. **Step by unit semantics** (`unit="bpm"` rather than `step={1}`).

## Commit semantics

While typing only the local draft is updated, and **blur or Enter commits**; the wheel and arrow keys are discrete actions per notch and commit immediately. This matches the mental model of settings-type forms: half-finished edits do not write to Redux / the backend on every keystroke.

## Why native `step` is `any` and not the unit step

Native `step` is a **value constraint**, not "how far the wheel goes": `<input type="number" step="16">` judges 4 as `stepMismatch`, so when the form is submitted the browser pops up "Please enter a valid value. The two nearest valid values are 0 and 16." and **blocks the submit** — what the user sees is a native prompt unrelated to this app (measured: the render cache's "audio chunk size minimum" with default 4 and step 16 triggers it as soon as Save is pressed). Any unit with a coarse step > 1 (percent 5, levelDb 3, milliseconds 10, kilobytes 16…) has this hazard, and it merely happens not to trigger when the value is an integer multiple. So numeric validity is expressed only by "clamp on input + unit step", and native step is always `any`; the arrow-key stepping is instead implemented by this component itself by unit semantics (see onKeyDown below).
