# vibratoPitch.ts

Source: `frontend/src/features/vibrato/vibratoPitch.ts`

Adaptation of the pitch parameter's "unset" sentinel to the vibrato pipeline.

## Semantics

In the parameter values of `pitch`, **0 = no pitch detected** (unvoiced / silent frame); real pitch is a semitone value 1..127. The backend (both the read and write sides of `commands/params.rs`) and the frontend write entry (`paramRanges.clampParamWriteValue`) go by this, and every transform in the parameter editor also obeys "0 in, 0 out".

## Why vibrato needs a separate adaptation

The baseline anchors of vibrato are **read from the two ends of the selection**. As soon as the first / last frame is not a real note, the anchor is pulled off: `baseline: "line"` pulls the whole selection toward that wrong value, and the pitch actually sung in the middle is wiped out entirely. And "selecting a whole phrase" almost certainly includes breaths at the start and end of the phrase, so this is the norm and not an edge case.

## "Not a real note" comes in two kinds, and judging only `== 0` misses the second

1. **Not detected**: the value is 0. The criterion is `> 0` (consistent in four backend places: `renderer/utils.rs`, `pitch_editing.rs::is_voiced_at_time`, `params.rs`, `midi_export.rs`).
2. **Transition frames at voiced/unvoiced boundaries**: pitch trackers often give **low but non-zero** f0 estimates at onsets / offsets (20~40 Hz → MIDI 15~28). They evade `== 0` and also pass the write entry's `1..127` legality check, so they get treated as "normal pitch". Adding only `> 0` does not cure them either.

So the judgement here is not per frame but **per note segment**, with the criterion taken from the existing MIDI export practice (the "candidate note" stage of `commands/midi_export.rs::pitch_curve_to_track_events`): a run of consecutive voiced frames must be **long enough** to count as a note, and short smears are never notes. Export uses it to decide "which segments deserve to be exported as a MIDI note"; here it decides "which segments deserve vibrato" — two consumers of the same question.

## Two things deliberately not copied from export

Export also cuts a continuous segment into several note **events** by "span over 1 semitone" and "stable on a semitone for 8 frames". That only hurts anchors: a vibrato selection often spans several notes and may itself carry a large vibrato (swing easily exceeding 1 semitone); copying it would cut anchors inside the vibrato.

## Why anchors take the note segment's representative value (median)

The **boundary frames** of a note are exactly where the tracker is least reliable (the decay tail of onset / offset hugs the breath). Taking a representative value makes the anchor land steadily on the note itself; the export side likewise takes the center value (`round((min+max)/2)`) rather than boundary samples. A visible corollary: when `baseline: "line"` lands on a **single** note, the anchors at both ends are the same, so this segment is flattened to the note's representative pitch — which is exactly what a "line" should mean (straighten the pitch), not "follow from onset to tail".

Callers need only one pair of functions: {@link planVibratoTarget} plans the landing, and {@link suppressNonTargetFrames} restores the frames that must not move to the sentinel before writing back.
