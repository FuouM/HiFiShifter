# PitchSnapMenu.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/PitchSnapMenu.tsx`

The pitch-snap button and its right-click menu (semitone / scale, and "Settings…").

## Interaction is isomorphic to "auto scroll" and "ripple edit"

This is the unified shape of **all "switch × mode" buttons** in this app:

- Left click = switch (`togglePitchSnap`);
- Right click = expand the mode menu (semitone / scale) below the button;
- **The icon draws the mode, not the switch**: the switch is conveyed by the button's solid/accent state (`active`) + `aria-pressed`. The old version also drew "off" as an icon (the semitone icon dimmed + a slash), so the same button had three graphics, two of which differed only by a switch value — the user had to first tell "is this off or semitone mode".
- **The tooltip is always "function name: mode name"** (`音高吸附：半音`). The old version swapped it to "音高吸附：禁用" when off, which put the switch in a position that should only state the mode.
- The small triangle at the bottom right is drawn by `AppIconButton`'s `menuCaret` (same source as other toolbar buttons).

## Isomorphic to the draw tool menu

Both are "anchor shell + AppAnchoredMenu": the menu body is mounted to the theme scope, and the shell only provides the rectangle, so the shell must always stay mounted. The only differences are the menu content and the source of the active state.

## Why the active state reads `effectivePitchSnapVisual`

While dragging with the "temporarily invert snap" modifier held, the button must show the inverted state (same technique as the timeline snap button). That is a temporary inversion of the **switch**, unrelated to "is it currently semitone or scale", so it affects only `active`, not the icon and tooltip.
