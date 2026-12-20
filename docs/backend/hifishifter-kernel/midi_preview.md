# midi_preview.rs

Source: `backend/hifishifter-kernel/src/midi_preview.rs`

MIDI audition is a lightweight synth used only as an editing reference. There is no
sampler, no General MIDI emulation and no external plugin call. It answers one question:
"roughly what melody/harmony is this MIDI passage?" The synth is therefore deliberately
minimal (sine/triangle/saw), plays at low volume by default, and is completely isolated
from mixdown, export and the render cache.

The synthesis is stateless: the phase at frame n is computed directly from "seconds since
the note start" at that frame, and no oscillator or envelope state is kept. Seek, loop and
block boundaries therefore leave no tails or clicks, and the audio-thread rule of "no
allocation, no locks" is met.

## `NoteAge`

A note's age at one frame exists in two domains, and they must stay separate.
`clip.playback_rate` maps source time to project time: rate = 2 means 2 s of source
content plays in 1 s of project time.

- Oscillator phase and ADSR follow the time that is actually heard, so they use `play_age`.
- Bend event offsets are stored in the source domain (`MidiExpressionEvent::time_sec`), so
  the lookup must use `source_age`.

The old implementation had a single source-domain age and multiplied it into the phase: at
rate = 2 the phase advanced 2 s per real second, doubling the frequency (an octave up), and
at rate = 0.5 an octave down. Stretching a clip is meant to change the time mapping, but it
changed the pitch as a side effect; this split fixes that.
