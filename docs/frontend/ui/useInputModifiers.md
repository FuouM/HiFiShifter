# useInputModifiers.ts

Source: `frontend/src/ui/useInputModifiers.ts`

The "device-feel multiplier" of drag gestures.

## Three independent things gathered in one place

1. **Pressure**: a stylus pressed lightly = fine, pressed hard = fast (continuous);
2. **Touch lead-in ramp**: for a short stretch right after the finger lands, move at 0.35×, filling the fine-mode gap caused by the touchscreen having "neither a modifier key nor a second finger";
3. **Touchpad low-speed compensation**: offsets the speed loss of the operating system's acceleration curve in the slow range.

## Why gather them in one place

The product of the three is "how fast to move this frame". Computed scattered across call sites, some are bound to be missed (exactly the old problem that `penInput.ts` was wired into only 6 call sites). And they must **all** obey the same invariant — multiply only this frame's increment (see `utils/axisGain.ts`).

## Why it lives in `src/ui` and reads Redux

The same reason as `useFineAdjustModifier`: `src/ui` is this app's symbiotic design-system layer, and reading one setting in exchange for "the capability cannot be forgotten" is a good trade.

## Relationship with `useFineAdjustModifier`

The two are complementary and stackable: that one is the **discrete** modifier key pressed by the user (keyboard), this one is the **continuous** signal that comes with the device. This module does **not** touch modifier keys, so callers still pass through `advanceFineAxisDrag` first as before.

## Design constraint

The multiplier computation is pure functions (`pressureCurve` / `inputProfile`); this hook is responsible only for "reading the settings + holding the per-gesture state".
