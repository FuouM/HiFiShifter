# inputProfile.ts

Source: `frontend/src/utils/inputProfile.ts`

The pointer device **capability profile**: gathers "differences between devices" into one data table.

## Why a data table and not if branches

Adding an `if (isPen) … else if (isTouch) …` to gesture code for every new device makes each interaction surface grow its own set of checks, and some are bound to be missed (the status quo is exactly this: the judgement of `penInput.ts` is wired into only 6 call sites). Here the differences are written as constants, and interaction surfaces uniformly ask "what is this device's profile", so adding a device = adding a row, not adding a batch of branches.

## Division of labour with `penInput.ts`

- `penInput.ts`: **decides** which kind of device an event belongs to (pure boolean / classification), stateless.
- This file: **describes** what capabilities this kind of device has, how large the tolerance should be, and whether the other hand is available. The former is input, the latter is policy.

## Relationship with `fineAxisDrag.ts`

This file produces only "multipliers" (`dragGain`, etc.) and does no displacement scaling itself — scaling must be done by the caller **multiplying onto the increment** (see the head of `fineAxisDrag.ts`: scale only the increment, never recompute the accumulated amount). This file is the **data source** of that rule, not its replacement.

## Design constraints

1. **The mouse profile must be byte-for-byte identical to the behaviour before this file was introduced**: all scales are 1 and thresholds are the original values. This is the guarantee of zero regression, and is pinned by unit tests.
2. **Unknown devices are treated as a mouse** (following the lenient fallback of `penInput.ts:28-30`): synthetic events and test stubs must not be unexpectedly intercepted because of this file.
3. Pure data + pure queries, no contact with DOM / React, fully unit-testable in the node environment.
