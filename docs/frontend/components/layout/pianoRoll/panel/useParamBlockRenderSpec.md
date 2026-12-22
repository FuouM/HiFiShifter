# useParamBlockRenderSpec.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useParamBlockRenderSpec.ts`

The single derivation point of the parameter-block render spec (PianoRollParamBlockSpec).

## Why a hook rather than a pure function

The inputs include 9 refs (drag snapshot / stretch gesture / visual transaction / value cache …). They are written by imperative paths and **do not trigger rendering** — so the explicit gate paramBlockStructureTick must open the memo once. Keeping this here, rather than scattering it back into the panel model, is so that "where does block geometry come from" has only one answer.

## Priority order (must not be changed)

1. Visual transaction (and the epoch is still valid)
2. Edge stretch / create preview
3. Drag snapshot (and key / gesture / commit all allow it)
4. canonical (computed on the spot from canonicalBlocks)

Swapping 2 and 3 brings back "jumps into place only on release, does not follow the hand".

## Why framePeriodMs / curveOwned are passed by value rather than as refs

They are read once during render, at the same moment as the memo evaluation; passing refs would only leave the dependency array unable to express "these two fields changed".

## New imperative write points must bump

Any path that writes these refs outside React (drag snapshot / stretch / create / visual transaction / value cache) **must** also call `bumpParamBlockStructure()`, otherwise the memo is not recomputed — the symptom is "the block does not move" or "after release the block stays at the old position". The current list:

- the panel's `invalidateParamBlockSpec` (bumps every time);
- `invalidateParamBlockVisualPreviews` (bumps when undoing previews);
- block drag commit / cancel (the finally and catch of `paramBlockDrag`);
- the pointerup of stretch / create;
- every `setParamBlockState` of `useParamBlockState`.

A new path that misses this raises no error and merely freezes the picture — this is this module's only implicit contract.
