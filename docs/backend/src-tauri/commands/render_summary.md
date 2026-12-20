# render_summary.rs

Source: `backend/src-tauri/src/commands/render_summary.rs`

Render-reuse summary for one project load.

## Why a separate summary layer

Opening a project loads incrementally: pitch analysis finishes batch by batch, each batch
unlocks renderable clips, and each unlock triggers another background render pass. A measured
465-clip project ran a dozen or so passes while opening, with
`6 clips / 35 clips / 137 clips / ... / 465 clips`.

Reporting per pass is therefore meaningless to the user: pass 1 is `6/6`, pass 3 is `5/35`, and
only the last pass is `156/465`. The denominator is the number of clips processed in that pass,
not the project size, so the user sees a series of contradictory intermediate values, none of
which is the final reuse rate.

This module fixes the basis at project level:

- the denominator `project_total` = total number of clips this project needs rendered
  (independent of pitch-analysis progress);
- the numerator accumulates reuse over the whole load, deduplicated per clip, and survives pass
  restarts.

## Difference from the `render_cache` session statistics

The `session_*` counters of `render_cache` are process-level (accumulated across projects) and
serve long-term observation in the settings panel. This module is load-level: it is reset when a
project is opened or created and only serves the single hint "how much did this open save".
