# fadeLineClickGesture.ts

Source: `frontend/src/components/layout/timeline/hooks/fadeLineClickGesture.ts`

Single-click / double-click disambiguation for fade envelope lines (time window + target key).

## Why not PointerEvent.detail

The UI Events spec only guarantees detail = click count for mouse event sequences. The `detail` of pointerdown is constantly 0 in some WebViews (WebView2, used by Tauri, etc.), which breaks double-click detection based on `detail >= 2`. This module instead uses a deterministic **time window + target key** rule: a second press on the same target key within DOUBLE_MS counts as a double click.

Note: there is no longer any seek delay. Playhead interaction has been lowered to the lowest priority (pointer-events-none), and the seek landing point of a single click on the envelope line converges to the inner edge of the fade region, so the first click's seek does not conflict with the double-click reset.
