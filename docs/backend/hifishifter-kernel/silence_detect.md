# silence_detect.rs

Source: `backend/hifishifter-kernel/src/silence_detect.rs`

Silence detection: finds silent sections inside a Clip's active Take consumption window.

## Design points

- The analysis runs in the **timeline domain**, after unrolling the virtual signal with the
  engine's playback semantics (forward / reverse anchored window / Loop rewinding the whole file
  / slip leading silence, all using the same fetch rules as
  `audio_engine::mix::sample_clip_pcm`), so "detected silence = silence actually heard".
- The analysis works on the **source audio itself** and ignores Clip gain / fades / track volume
  (silence is a content property and must not depend on mix settings).
- A coarse pass uses a 5 ms hop (aligned with the parameter line's `frame_period_ms`); boundaries
  are refined in 0.25 ms steps within +-25 ms, then inset by the padding margin.
