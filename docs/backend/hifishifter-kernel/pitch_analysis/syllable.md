# syllable.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/syllable.rs`

Singing syllable boundary estimation (pure Rust, no model dependency).

## Why there is no "lyric syllable recognition"

Without lyrics or forced phoneme alignment, "which word is this" cannot be determined
uniquely from audio. The module only estimates the **syllable boundaries inside voiced
segments**: it runs VAD on the existing per-frame level, picks candidate onsets from pitch
stability and energy / spectral-flux changes, then converges with minimum / maximum segment
length constraints.

## Input

`level` and `pitch` share one frame rate (the project's existing analysis cache uses 5 ms per
frame) and cover the source media. `level` is a linear amplitude; `pitch` is a MIDI pitch with
0 meaning a silent frame. Either may be missing: with level only it degrades to VAD + energy
change, with pitch only pitch jumps are still usable.

## Output boundaries

The returned intervals are **source-domain seconds**, contiguous and non-overlapping, for
persistence on the Take; on display they are projected to the timeline by trim / rate /
reverse / Loop.
