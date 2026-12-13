# vibratoAudition.ts

Source: `frontend/src/features/vibrato/vibratoAudition.ts`

Vibrato audition player.

## Why not the piano roll's `PianoKeySound`

Its API is designed for piano keys: `osc.frequency.value` is static and cannot take a pitch curve that varies over time; `activeOscillators` is keyed by `midiNote`, `play` simply `return`s for the same key, and its lifecycle is "sounds while held, stops on release". Audition wants "scheduled once, ends by itself, can be interrupted by the next play" — forcibly extending it would break those two semantics. So a **new player is created here, copying its timbre recipe** (triangle + lowpass + compressor + attack ramp), and the sound matches the piano keys — exactly the requirement "sounds like the piano roll's MIDI sound".

## Three invariants

Copied from the header comment of `features/fileBrowser/audioPreview.ts` (the best precedent of an audio singleton in this repo; the comment says outright "hold these on every change"):

1. **Before any `osc.start()`, the previous voice must be stopped first.** Although there is no `await` in `play()`, a "double click" can still stack the second play on the first — the old one must be abandoned in place. Otherwise an orphan is left that is "still sounding but no longer registered": `stop()` cannot stop it, and the user hears two stacked.
2. **Every started source must be registered**, and `stop()` stops them one by one, leaving no orphan.
3. **Failure must converge**: when `AudioContext` does not exist (jsdom tests, no sound card) return `false` and exit quietly, never throwing to the caller — audition is a nicety and must not cause an error.
