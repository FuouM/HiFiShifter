# usePianoRollSelectionActions.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollSelectionActions.ts`

**Selection-scoped** panel actions: extract a vibrato preset, apply vibrato, save as pitch reference, export MIDI.

## Why a separate hook

These four actions used to sit between edit command dispatch and the tool icons (at the tail of the model). They share one shape: all hand "current selection + current parameter + root track" to the implementation in `pitchReferenceOps`, which decides how to read and write; they also share one premise — **with no selection, do an implicit select-all first** (scope = the whole parameter curve), consistent with the other selection-scoped operations in the context menu.

## Ownership unchanged

`selectionRef` / `paramView` / `editParam` still belong to the panel and data-fetching hooks; here only the declarations of six `useCallback` / `useMemo`s are moved into the sub-hook: call site, hook order and dependency arrays all stay in place, so rendering behavior is byte-for-byte identical to before the split.
