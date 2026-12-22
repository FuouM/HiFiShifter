# paramBlocks.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlocks.ts`

The pure derivation model of the parameter editor's "syllable blocks".

## Why blocks do not enter the project file

Syllable boundaries should ultimately come from pitch analysis / word segmentation results; the first version derives them on the frontend from existing Clips + MIDI notes / curves, so that interactions such as tools, display, multi-select and merge can be used and verified in real use first. The user's manual merge choices are saved in the in-session `ParamBlockState`, without copying parameter arrays or rewriting Clip geometry.

## Coordinates

Always **project seconds**. The parameter curve itself is in the frame domain, but here we only do "which time range this block covers", projecting through `TimelineAxis` at draw time; the block height is evaluated as the mean of the current parameter curve over the member range.

## Scope

Blocks are built only within the current root-track group. A cross-group block has no unique parameter owner, so the first version rejects it outright.
