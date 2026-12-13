# pressureCurve.ts

Source: `frontend/src/utils/pressureCurve.ts`

Mapping curve from pressure → displacement multiplier (pure functions, unit-testable).

## What it solves

A digitiser pen's pressure is a continuous 0..1 quantity, but the **usable range reported by drivers varies enormously**: Wacom commonly gives 0..1, some domestic tablets max out at 0.15..0.9, and some devices stay at 0 forever. Mapping straight linearly as `[0,1]` gives "a light stroke already maxes out" or "no matter how hard, nothing moves".

## What it produces

A **positive real multiplier**, which the caller **multiplies onto this frame's displacement increment**. It must never be used to recompute the displacement already accumulated — that would, at the instant of lifting the pen, separate the value from the hand and make it jump back, exactly the defect shape recorded in `fineAxisDrag.ts:1-9`. This module is responsible only for "how fast to move this frame".

## Why automatic calibration is a must

Some drivers exceed the configured physical upper bound (a few pens can report above 1.0); without raising the bound "pressing harder gets no faster", and the top of the range is wasted. `observePressure` raises the upper bound to "the maximum observed × 1.05", so the full range is always reachable.

## Why only raise, never lower

Lowering looks tempting ("this tablet only reaches 0.5, so treat 0.5 as full range"), but it would judge **a light stroke** as "you are already pressing with all your might", and within the same gesture the value would travel faster instead — exactly opposite to the intent "light = fine", and the user has no way to notice. Raising the bound only ever means "you can still go faster", and it can never become more sensitive than configured out of thin air. For a device whose range really is low, the way out is to lower `ceiling` or raise `maxGain` in the settings (see §settings), not to have the program guess.

## Division of labour with `inputProfile.ts`

That one answers "does this device have a pressure channel", this one answers "if it does, convert it into how large a multiplier". The former is capability, the latter is feel.

## Design constraints

Pure functions + pure data, no contact with DOM / React, fully unit-testable in the node environment. Devices without pressure (mouse / touch) never get here — the caller gates on `profile.hasPressure`.
