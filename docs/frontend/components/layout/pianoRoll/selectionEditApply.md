# selectionEditApply.ts

Source: `frontend/src/components/layout/pianoRoll/selectionEditApply.ts`

The orchestration module for selection edits (dialog ops such as transpose / set pitch / shift±): "fetch → edit → edge fade → write back".

Extracted from the inline closure in PianoRollPanel.tsx (the original implementation was about 140 lines, duplicated line by line with usePianoRollInteractions.applyEdgeSmoothingToDense). Edge fade now goes uniformly through paramSmoothing.applyEdgeBlend (delta-space crossfade).

Key semantics (differences from the old implementation, all fixes decided by the plan):

1. The transition band width is scaled in milliseconds (each side ≤ strength% × 60ms, capped at selection/4), and no longer scales linearly with selection length;
2. The changeFactor heuristic is deleted (the old implementation suppressed fading by "pre-edit boundary jump" — the more discontinuous the material, the weaker the fade, the opposite of the goal);
3. Unvoiced sentinel frames (pitch=0) never get a non-zero value written (a bug of the old implementation);
4. The amount written outside the selection = w × the extension delta of this edit (composable; repeated edits do not accumulate distortion).
