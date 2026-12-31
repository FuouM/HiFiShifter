# syllable.rs

Source: `backend/src-tauri/src/commands/syllable.rs`, `syllable/batch.rs`

Syllable analysis for the parameter blocks: GAME where the model is installed, otherwise the VAD
fallback. The result is stored on the take.

## Batches (`syllable/batch.rs`)

`analyze_clip_syllables_batch` exists because the usual caller, a Compose root with many clips,
asks about clips cut from one recording. One command per clip decoded that recording once per clip
and ran GAME once per clip, padding included.

- Clips are grouped by source path. `analyze_source_windows` decodes a source once and merges
  overlapping windows, so its cost follows the audio heard and not the number of clips.
- Each clip still commits alone, under a short lock and against its own take, digest and window. A
  clip edited during the analysis fails by itself and does not spoil the batch.
- The block view of a root is sent once at the end. One view per clip made the frontend lay out the
  same root again and again.
- The cancel flag is cleared once, when the batch starts. Clearing it per clip lost a cancel that
  arrived between two clips.
- A cancel is not an analysis failure: no VAD result is stored, because that would count as a
  finished analysis and GAME would never run. Clips left over reply `analysis_cancelled`, which the
  frontend may retry.
