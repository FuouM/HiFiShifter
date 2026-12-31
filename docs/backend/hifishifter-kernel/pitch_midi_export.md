# pitch_midi_export.rs

Source: `backend/hifishifter-kernel/src/pitch_midi_export.rs`

Plans the pitch-curve MIDI export: which audio covers the curve, where GAME puts note boundaries,
and which candidates result. Encoding stays in [`midi_export`](midi_export.md).

## What GAME decides

Only the boundaries of voiced notes. Pitch and bend always come from the user's edited curve;
GAME's `midi_note` is ignored. The export only reads: it writes no take analysis and no baseline,
and leaves no undo step.

## Units and coverage

A unit is one clip's active take and the project ranges it covers, computed with the same
projection as the parameter blocks (rate, reverse, loop). Clips whose pitch comes from MIDI notes
have no units. Inside a covered range GAME's notes are used and silence stays silence; outside it
the classic scan runs, so parts without audio still export.

A take that already has a current GAME analysis is reused. `is_current_for_window` also accepts VAD
results, so the algorithm is checked too.

## Fallbacks

GAME missing, failing or returning nothing never fails the export: the range uses the classic scan
and the reply carries a warning (`GAME_MODEL_UNAVAILABLE`, `GAME_ANALYSIS_FAILED`,
`GAME_EMPTY_SEGMENTATION`, `GAME_SKIPPED_PITCH_SOURCE`, `GAME_PITCH_RANGE_CLAMPED`), each code once.

## Progress and cancel

Both are process-wide and separate from the syllable analysis progress, which the block layer
shows. Only one export runs at a time (`pitch_midi_export_busy`), because the cancel flag is
shared. Cancelling without a running export does nothing, so it cannot stop the next one.

## Preview

`preview_pitch_midi_export` uses the same planning but reads no curve and runs no model.
`game_window_count` counts merged windows, as the export's progress does.
