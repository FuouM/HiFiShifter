# paramBlockBaseCover.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockBaseCover.ts`

Param block base cover · source-domain clipping

## Responsibility

Clips a baseCover to "the source-domain members the current run / fragment actually owns".

## Why clipping is necessary

A baseCover expresses "which part of the base block I replace". A multi-run Loop block copies the same parent baseCover to each run when synthesized; without clipping, editing only the 2nd run would also suppress the base blocks under runs 1 / 3, leaving inexplicable blanks on screen.

## Rules

- Keep only spans with the same clip / take / cycle as the member and with a source-domain intersection;
- `full:true` only when the original cover is full **and** every cover span is fully covered by the member; any clipping downgrades to `full:false`, avoiding "half a base block still claiming the whole block is replaced".
