# render_stats.rs

Source: `backend/src-tauri/src/commands/render_stats.rs`

Render-time statistics: a zero-cost answer to "is this machine actually slow?".

## Why it exists

`benchmark.json` in the diagnostics bundle runs a synthetic inference (1024 frames, 5 rounds,
empty mel). It answers "how fast can ORT run on this machine". Users, however, complain that
dragging is laggy, which is the cost of real rendering (real mel, real cache hit rate, real
audio duration). The two can differ by an order of magnitude, and the synthetic benchmark
cannot run at all on mobile (see the file header of `run_benchmark_smoke`).

Background rendering already records `elapsed_ms` per clip (only the slow ones are logged).
This module puts the same number into a bounded ring buffer: no extra measurement is taken,
the already computed value is just kept. The diagnostics bundle reads p50 / p95 from it, which
is closer to what the user feels than the synthetic benchmark.

## Why a bounded ring buffer

Rendering is long-running: one project may render thousands of clips. Keeping everything would
make the diagnostics bundle grow with project size; keeping the latest 256 renders is enough
for stable percentiles and uses constant memory.
