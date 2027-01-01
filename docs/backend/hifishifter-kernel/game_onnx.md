# game_onnx.rs

Source: `backend/hifishifter-kernel/src/game_onnx.rs`

ONNX inference for GAME auto note chunking (OpenVPI Generative Adaptive MIDI Extractor).

## Why it exists

The parameter editor's "chunks" must correspond to note events. A level-based VAD only finds
voiced stretches; it cannot reliably tell a syllable change inside a long vowel or a
re-attack inside a glide. Such boundaries need joint pitch and content modeling. GAME is the
successor of SOME and uses encoder → D3PM segmenter → bd2dur → estimator to produce note
boundaries, durations, pitch and voiced flags.

## Why not reference HachiTune / dataset-tools directly

HachiTune is AGPL-3.0 and cannot be copied into this project. OpenVPI's `dataset-tools` has a
C++ `GameInfer` that can be used as a reference, but this project's audio, caches and model
paths all live in the Rust kernel. The inference pipeline is therefore rewritten against GAME's
public ONNX tensor contract and only reuses the existing `ort` wrapper.

## Input and output

Input is 44.1 kHz mono PCM. The model configuration requires `timestep = 0.01 s`, i.e. 441
samples per frame. Output is source-domain second-level note events; silences and rests are
kept as events with `voiced = false`, so the caller decides at the display layer whether to
draw a chunk instead of silence being disguised as a syllable.

## Degradation

A missing model, a load failure or an inference failure returns an error, and the caller
explicitly falls back to the existing VAD. It must never silently return an empty range
list, otherwise the frontend would think "there are no notes" and treat the whole clip as one
chunk.

## `GAME_MAX_WINDOW_SEC` (per-inference audio length limit)

GAME is a 100 fps attention map with cost around O(T²), so windows need a limit. It used to be
60 s, which `split_waveform` then cut into 50 s blocks without padding. On an RTX 3050 Laptop
(4 GB) a DirectML run of that size triggered a Windows GPU timeout (TDR, LiveKernelEvent 141) and
froze the machine. 30 s (3000 frames) is close to the 33.8 s window that is known to work and
below the 50 s hard cut, so a window is never cut a second time.

## `GAME_WINDOW_PAD_SEC` (window context pad)

D3PM boundary decisions look at the surrounding context: cutting right at a window edge makes
the model read "being cut off" as a boundary. So it is extended by 1 s on each side, and only
events that intersect the original window are kept, with their full bounds.

## Window cache (`GAME_CACHE_WINDOWS`)

Keyed by content + range + model + inference parameters. It does not reuse the
`analyze_source_file` cache because that table is keyed by the whole source. The bug being
fixed was "a 0.23 s clip triggers a 332 s inference"; with no range in the key every caller
would have to pay for the whole source.

## `GAME_UNPRODUCIBLE` (negative memory)

"GAME cannot produce a result for this material" is a stable conclusion (missing model,
unsupported sample rate, out of GPU memory). Without negative memory, 52 clips would each
retry once and then do it all again in the next round, and the user would see "stuck at 2%
forever".

## `merged_window_count`

Batch analysis must know the total window count before the first inference starts, so that
"done / total" can be drawn as a monotonically advancing progress bar. The merge rule must be
the same implementation (`merge_windows`) as the real analysis, otherwise the progress goes
backwards or exceeds 100% at merge boundaries. `media_sec` is infinite there: only ranges are
counted and no audio is read; the real analysis still clips to the file length.

## `analyze_source_windows`

Why it must work per window: GAME is a 100 fps attention map with cost around O(T²). A 0.23 s
clip needs only 23 frames, yet the whole 332 s source (33 200 frames) used to be run for it. On
a real machine that run started at 20:52:59 and had not finished when the session ended (more
than 467 s), while the user had merely opened the parameter-chunk edit mode. The cost must be
proportional to the requested windows; that is the entire reason this API exists.

Windows are first extended by `pad_sec`, then overlapping / adjacent ranges are merged, and
each merged range runs one inference. Each original window gets the events that **intersect**
it, with their full source bounds; the visible range is cut later by the projection. The old rule
wanted the whole event inside the window. GAME notes are usually longer than a 0.1 to 0.3 s clip,
so those windows came back empty, the frontend read `analyzed=false` as retryable and analysed the
same clips forever (39 of 52 clips in one log).

`cancelled` is checked at each range boundary. On cancel the function returns
`Err("analysis cancelled")` and writes no cache at all, because a half result is worse than
none.
