# ParamStaticControls.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ParamStaticControls.tsx`

Toolbar tail: **static enum parameters** (including the vslib synthesis-mode dropdown) and the **algorithm dropdown**.

These parameters have no curve to draw (the backend marks them `static_enum`); their value is just "which one is chosen" — so they render as a button group or a dropdown, and write back through `handleStaticParamChange` (fire-and-forget).

## Why breath separation is not here

`breath_enabled` is rendered as pure-icon segments in the **dynamic parameter area** at the head of the gated group (breath + tension), because it is that group's switch. If it stayed in this segment (before the algorithm dropdown), switching the algorithm would shift the whole volume / pan / algorithm segment — which was exactly the earlier root problem. So this branch explicitly `return null`s, avoiding falling into the generic branch below and drawing another button with text.

## Why the algorithm dropdown sits with the static parameters

Both are "configuration of the current algorithm", and both are meaningful only when a track exists (the whole segment is not rendered when `rootTrack` is empty).

## Why Radix `Button` is still used directly here

The selected state is `solid + color="blue"` (hard-coded blue), while `AppButton`'s selected state follows the theme accent color (this project's default is iris) — migrating would change the hue, which is a visual decision and outside the scope of "splitting files". The design-system gate therefore settles by **file count**: this control was originally the only `Button` user in `ParamToolbar.tsx`, and after moving it away as a whole the original file no longer references it, so **the count is unchanged** (see the ratchet of `araConformanceGates`).
