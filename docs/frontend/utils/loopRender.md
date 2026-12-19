# loopRender.ts

Source: `frontend/src/utils/loopRender.ts`

Shared utilities for Loop (looping source) rendering

Loop semantics (aligned with the item LOOP of REAPER / VEGAS):

- Audio Clip (including pitch reference blocks converted from audio): wrapping happens over the **whole original media file** (floor_mod mapping, D = total media duration), consistent with the backend engine / offline rendering — the waveform is rendered in pieces as "head entry segment + whole-file repeat segments", and wrap nodes sit at the end of the head segment and at every whole-file cycle boundary thereafter;
- Pure pitch reference block (Pitch Reference, no source media): exactly the same as an ordinary media Clip — wrap period D = **the maximum end time of the note content** (the whole content), with silence outside the window;
- Loop period (timeline time) = period-source seconds / |playbackRate|;
- Wrap nodes draw an "inverted triangle" marker at clip-local time t = k·period (k = 1, 2, …); wrap points exactly at the clip start / end are not drawn.

For the period resolution logic see `resolveLoopCycleDescriptor` in `features/midiEditor/pitchCurve.ts` (originally in `MidiPitchTrackCanvas`; that component was deleted after becoming an orphan in the kernel rework, and the math moved into the former) — with source media → D; without source media → window span, kept consistent with the derivation of the audio waveform canvas.

## Merge note

The feature/tools branch has another `timelinePitchLineRenderer.ts` carrying math of the same name (a product of moving the pitch line to an independent sticky layer there). **Only one of the two implementations may remain**: this branch's pitch line is drawn by the detail layer (`timelineCanvasRenderer`), so the shared `pitchCurve.ts` math is kept, and that other one was deleted together with that branch's component.
