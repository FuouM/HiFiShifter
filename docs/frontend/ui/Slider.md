# Slider.tsx

Source: `frontend/src/ui/Slider.tsx`

Slider primitive — the **only** implementation of sliders.

## What it builds in

1. **Wheel stepping**: of 20 sliders, 4 (all Radix `Slider`) could not adjust the value with the wheel at all;
2. **Fine-adjust modifier key**: all 5 Radix `Slider`s did not support it;
3. **Unified appearance**: of 15 bare `range`s, 14 did not carry `.qt-range` and rendered in the browser default style — out of place with the rest of the app.

Everything now goes through Radix `Slider` (which brings theme adaptation and keyboard support), so the `.qt-range` class, prepared for bare `range`, is no longer needed. Existing bare `range`s only need to migrate over, without patching classes one by one.

## Why not bare `range`

Radix `Slider` already supports arrow keys / Home / End and the correct accessibility role; with a bare `range` both style and keyboard behaviour must be added by oneself, which is exactly why 14 places had missed `.qt-range`.
