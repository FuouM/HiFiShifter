# AutoScrollButton.tsx

Source: `frontend/src/components/layout/AutoScrollButton.tsx`

Auto-scroll toolbar button: left click toggles, right click picks the mode (scrolling / paging).

## Why a separate file

The main toolbar (`ActionBar.tsx`) is already 2000+ lines; this button brings two icons, a menu and a "choosing a mode also enables it" policy, and stuffing them back would only make that file harder to read.

## Interaction protocol

Fully isomorphic with `RippleModeButton` (left-click action + right-click menu), except that here left click is a **toggle** rather than "cycle" — the toggle and the mode are two orthogonal axes, and putting the mode on left click would destroy muscle memory.

## Why the two icons must be new

The old icon (`DoubleArrowRightIcon` from `@radix-ui/react-icons`, two right-pointing chevrons) expresses the single idea "keep going right" and cannot carry "two follow semantics". It has been **completely deprecated** with this change (no references remain in the repo). The new pair is deliberately different in composition: scrolling = a viewport window + playhead + continuous displacement inside the window; paging = current page → cross-page arrow → next page. Both share a 15×15 viewBox, `currentColor` and round caps, of the same family as neighboring buttons but **distinguishable at a glance**.

## Why the icons are attached to the menu items

Users make the "icon ↔ mode" pairing inside the menu; drawing it again next to the options means that after choosing, looking back at the button requires no re-inference.
