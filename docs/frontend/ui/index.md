# index.ts

Source: `frontend/src/ui/index.ts`

Design-system entry (`@hs/ui`).

## What this layer is

Token layer (CSS variables) → **primitive layer (this directory)** → composition shells (`AppDialog` / `AppContextMenu`).

The three are layered by change frequency: tokens do not change for months, primitives evolve monthly, composition shells may be overturned. Mixed into one "control base class", changing any layer would force the other two to move too.

## Two names that are not in the contract

This once listed `AppToolbar` / `AppPanel` as composition shells too. The former is only an implementation detail of `PanelToolbar` (the panel strip is this repo's own use case, not a general shell for third parties), and the latter was **never implemented**. Writing something undelivered into the public contract makes readers of the comment think they missed a module — so they were deleted, rather than adding an empty shell to make up the number.

## Significance for the extension API

This barrel is the public contract for third-party controls. A third party using `AppButton` automatically follows the theme and size system; if one insists on building one's own controls, consuming the `--qt-*` tokens (see `src/index.css`) also inherits the user's custom theme. So when adding a primitive, export it here too, and ensure its visual values come only from the token layer.
