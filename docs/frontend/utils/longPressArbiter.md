# longPressArbiter.ts

Source: `frontend/src/utils/longPressArbiter.ts`

Long-press arbiter: at any moment only one long-press consumer is allowed.

## Why it must exist

Touch has no "right button", so three things all want the same "press and hold":

1. **Context menu** (synthesised `contextmenu`) — 136 `onContextMenu` handlers are revived by it;
2. **Drag reorder** (press a track header and drag up) — its starting posture is exactly the same as a long press;
3. **The start of a two-finger gesture** (a second finger lands within 100ms after the first).

When all three take effect together, the symptom is not a crash but **actions fighting each other**: the user wants to drag a track, and a menu pops up instead, and after the menu pops up the drag continues, so on release the track jumps elsewhere. Such failures are extremely hard to attribute, because they appear only when "the hand shakes a little".

So: whoever arrives first declares, and the rest all give up. The declaration is **single-slot** — no counting is needed, because on touch only one finger can dominate at a time (when a second finger lands the first one's long press is cancelled, see `useLongPress`).
