# selection.rs

Source: `backend/hifishifter-kernel/src/editor/selection.rs`

Shared description of the parameter editor's "multi-selection to frame window".

The parameter editor (piano roll) selection is multi-segment (ascending, disjoint). Several
backend commands only have an old interface with a "single contiguous time window" (VocalShifter
clipboard paste, MIDI selection-mode import). This module gives them one multi-segment window
semantics:

- The offset base is the **start of the first segment** (same as the old single window; imported /
  pasted content aligns there as a whole).
- Only frames inside **some segment** are writable: gaps keep their value and are never filled.
- With no selection constraint (`ranges` empty) everything is writable, i.e. the old whole-range
  behavior.

The frontend counterpart is `pianoRoll/paramSelection.beatRangesToFrameRanges` (it converts beat
selections into frame ranges); the semantics must stay consistent.

## Why it lives in the kernel

It touches no device and no host: it only normalizes the selection segments sent by the frontend
into a frame window. The two chains that use it (clipboard paste, MIDI import) run in both the app
and the ARA plugin. Writing the semantics twice would put "the same selection on different frames
on the two sides".
