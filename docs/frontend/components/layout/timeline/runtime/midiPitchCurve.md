# midiPitchCurve.ts

Source: `frontend/src/components/layout/timeline/runtime/midiPitchCurve.ts`

Pitch-curve math for MIDI / pitch-reference blocks (pure functions, no React, no DOM).

## Main content

Lays MIDI note events (`MidiNoteEvent[]`) out into a **per-frame pitch array**, plus the Loop wrap description and the solving of clip-local times for wrap / media-boundary markers.

## Purpose

The timeline clip detail layer uses it to draw the pitch polyline and the "▽" wrap markers inside the body of MIDI / pitch-reference blocks (audio clips draw a waveform, MIDI clips draw a polyline).

## Relation to other modules

- These algorithms come **verbatim from `components/waveform/MidiPitchTrackCanvas.tsx`** (that component became an orphan with the kernel rework: its only mount point `TrackLane` was deleted, so the curve was lost for a while). **Do not rewrite**: `generateMidiCurveFromNotes` is aligned frame by frame with the MIDI branch of the backend `audio_engine::engine::emit_clip_pitch_data_for_clip` (frame period, trim window, playbackRate stretch, reversed mirroring, Loop anchor wrapping and fillGaps are all the same math). Any "equivalent rewrite" will report no error, and will only produce a **constant phase difference** between the track polyline and the curve pushed by the backend / the actual audio, which is very hard to attribute.
- The anchor math for wrap / boundary markers is **the same** as `modEuclid` / `resolveClipContentDurationSec` of `utils/loopRender.ts` (the derived source end of the consumption window, `resolveSourceEndSec`, is computed on the model side by `timelineCanvasModel` before calling this module): the value chain of the period D must stay consistent with waveform segmentation and the engine's note placement (if three paths each derive their own copy, the phases get out of step). This module is only responsible for "solving the marker positions"; drawing still goes through `loopRender.drawLoopMarkers`.
- Upstream consumers: `runtime/timelineCanvasModel.ts` (projects to pixels) → `runtime/timelineCanvasRenderer.ts` (draws in the detail layer).
