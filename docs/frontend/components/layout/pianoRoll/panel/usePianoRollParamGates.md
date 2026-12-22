# usePianoRollParamGates.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollParamGates.ts`

The parameter editor's **gates and visibility**: which parameters can be edited right now, and which curves should be drawn.

## Why a separate hook

This segment used to sit between the toolbar overflow tiers and the viewport measurement (in the front part of the model), but it describes the same chain of judgment: the track-level Compose switch and separation switch decide "whether the parameter takes effect", toolbar horizontal space decides "whether the pill yields", and the user's "eye" switch decides "whether the curve is drawn". The three were once confused into one (treating yielding as visibility), which made an extra secondary-parameter curve the user had never opened appear on the canvas out of nowhere — the explanation in that file pins down this boundary.

## Why only the "order" of yielding remains here

"How many to yield" was once computed by this hook as `clamp(toolbarTier - 2)`, and the view `return null`ed accordingly. But the tier is measured from **content width** — content growing and shrinking with the tier is self-feedback (flipping every frame between tiers 2⇄3). Now this hook provides only the order, and the conversion from tier to slot `hideAt` is done in the view (`gatedPillHideAt`), decoupling content from tier completely.

## Ownership unchanged

All state still belongs to the panel (the declaration positions of `editParam` / `secondaryParamVisible` / `hoveredReferenceRootTrackId` and the registration order of the two `useEffect`s all stay at their original relative positions); here only the statements are moved into a sub-hook, so hook order and dependency arrays are identical statement for statement to before the split.
