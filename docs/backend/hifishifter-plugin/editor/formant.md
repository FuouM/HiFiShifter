# formant.rs

Source: `backend/hifishifter-plugin/src/editor/formant.rs`

Plugin-side clip source formant analysis command. Its payload is field-for-field identical
to the standalone App's `commands/formant.rs`: the frontend formant tool window reads the
same TypeScript type (`ClipFormantAnalysisResult`) in both modes, so the field names must
stay in sync.

## Why the App's analysis is reused

The implementation calls the App's `formant_cache::get_or_compute_formant_analysis`
directly. At load time the plugin has already materialized the ARA-authorized host PCM into a
**private analysis copy** referenced by `clip.source_path`
(`kernel::editor::host_pcm::materialize`), so the code decodes the plugin's own WAV, not the
host media file. Slicing, reverse pre-inversion and channel averaging therefore match the
App exactly: the same clip shows the same formant positions in both modes.
