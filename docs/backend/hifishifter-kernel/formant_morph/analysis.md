# analysis.rs

Source: `backend/hifishifter-kernel/src/formant_morph/analysis.rs`

Clip source formant statistics (for frontend visualization).

## Contents

- `FormantAnalysisSummary`: statistical F1/F2 (median over detected frames) + a sparse track +
  voiced-frame ratio + a diagnostic message.
- `analyze_clip_formants`: mono PCM -> downsample to the analysis domain -> LPC -> candidate
  screening -> statistics. It **shares the same lpc/track code as the main DSP flow**, which
  guarantees "the position the UI shows == the position the algorithm actually decided"
  (otherwise the diagnostics would mislead).

## Relation to other modules

Pure computation only (no I/O, no cache); decoding and caching are in `formant_cache.rs`, and the
Tauri command wrapper is in `commands/formant.rs`.

## Maintenance

The threshold screening of this module has exactly the same source as the DSP. If the screening
parameters of lpc/track are adjusted, the displayed result follows automatically and needs no
separate maintenance.
