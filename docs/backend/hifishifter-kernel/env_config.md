# env_config.rs

Source: `backend/hifishifter-kernel/src/env_config.rs`

Typed accessors for every `HIFISHIFTER_*` environment variable the kernel reads. The variable
names are string literals only in this file; `scripts/checks/check-kernel-env-reads.py` fails when
another kernel production file contains a `"HIFISHIFTER_` literal (`build_info.rs` is exempt: it
reads compile-time `option_env!` git metadata, not the process environment). Tests set the
variables by their literal names.

## Conventions

- An accessor reads the process environment on every call. Callers that need a read-once value
  keep their own `OnceLock` (FCPE mel parameters, chunk frames, caches, WORLD f0 settings).
- An accessor returns `None` when the variable is unset, not valid UTF-8 (where the accessor
  uses `std::env::var`), unparsable, or outside the accepted range. The default lives with the
  caller and is listed below.
- Parsed numbers are trimmed before parsing unless the table says "raw".
- Path accessors come in three shapes: **trimmed + unquoted** (`"` stripped, model locations),
  **trimmed** (config/log/models dirs), **verbatim** (plugin cache dir, SoundTouch DLL, ORT
  profile prefix).

## Variables

| Variable | Type | Default (caller) | Effect |
| :-- | :-- | :-- | :-- |
| `HIFISHIFTER_CONFIG_DIR` | path (trimmed) | platform config dir | Config directory override. |
| `HIFISHIFTER_LOG_DIR` | path (trimmed) | platform log dir | Log directory override. |
| `HIFISHIFTER_MODELS_DIR` | path (trimmed) | shared model store | Whole-tree model directory override. |
| `HIFISHIFTER_PLUGIN_CACHE_DIR` | path (verbatim) | per-user cache dir | Root of the plugin PCM content cache. |
| `HIFISHIFTER_SOUNDTOUCH_DLL` | path (verbatim) | pack layout lookup | SoundTouch library tried first. |
| `HIFISHIFTER_LOG_VERBOSITY` | string (raw, blank = unset) | persisted setting | Log verbosity override. |
| `HIFISHIFTER_LOG` | string (raw, blank = unset) | persisted setting | Legacy log level override. |
| `HIFISHIFTER_ORT_EP` | string | `auto` / role default | Global ONNX Runtime EP. Two parsers, see below. |
| `HIFISHIFTER_HIFIGAN_ORT_EP` | string (lower-case, non-empty) | global / role default | Per-model EP, vocoder. |
| `HIFISHIFTER_FCPE_ORT_EP` | string (lower-case, non-empty) | global / role default | Per-model EP, pitch detector. |
| `HIFISHIFTER_HNSEP_ORT_EP` | string (lower-case, non-empty) | global / role default | Per-model EP, separator. |
| `HIFISHIFTER_GAME_ORT_EP` | string (lower-case, non-empty) | global / role default | Per-model EP, GAME. |
| `HIFISHIFTER_DML_DEVICE_ID` | i32 (Windows) | most-VRAM adapter | DirectML adapter index. |
| `HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX` | path (verbatim) | off | Enables ORT operator profiling for the separator. |
| `HIFISHIFTER_FCPE_ONNX` | path (unquoted) | model store | FCPE model file. |
| `HIFISHIFTER_FCPE_MODEL_DIR` | path (unquoted) | model store | Directory holding `fcpe.onnx`. |
| `HIFISHIFTER_FCPE_SAMPLE_RATE` | u32 `> 0` | 16000 | FCPE input rate (Hz). |
| `HIFISHIFTER_FCPE_HOP` | usize `> 0` | 160 | Mel hop (samples). |
| `HIFISHIFTER_FCPE_N_FFT` | usize `> 0` | 1024 | FFT size. |
| `HIFISHIFTER_FCPE_WIN_SIZE` | usize `> 0` | 1024 | STFT window. |
| `HIFISHIFTER_FCPE_FMIN` | f32 finite `>= 0` | 0 | Mel lowest frequency (Hz). |
| `HIFISHIFTER_FCPE_FMAX` | f32 finite `> 0` | sample rate / 2 | Mel highest frequency (Hz). |
| `HIFISHIFTER_FCPE_F0_GAP_MS` | f64 (raw, not trimmed) | 0 | Short-gap fill of the FCPE f0 curve, clamped to 0..=200 ms. |
| `HIFISHIFTER_HNSEP_ONNX` | path (unquoted) | model store | HNSEP model file. |
| `HIFISHIFTER_HNSEP_MODEL_DIR` | path (unquoted) | model store | Directory holding `hnsep.onnx`. |
| `HIFISHIFTER_HNSEP_CACHE_CAPACITY` | usize `> 0` | 128 | Separation cache entries. |
| `HIFISHIFTER_GAME_MODEL_DIR` | path (unquoted, lossy) | model store | GAME model directory. |
| `HIFISHIFTER_NSF_HIFIGAN_ONNX` | path (unquoted) | model store | Vocoder model file. |
| `HIFISHIFTER_NSF_HIFIGAN_CONFIG` | path (unquoted) | `config.json` next to the model | Vocoder config. |
| `HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR` | path (unquoted) | model store | Vocoder model directory. |
| `HIFISHIFTER_NSF_HIFIGAN_SEGMENT_FRAMES` | usize `> 0` | 0 (off; needs `>= 16`) | Mel-stretch segment length (frames). |
| `HIFISHIFTER_NSF_HIFIGAN_OVERLAP_FRAMES` | usize `> 0` | main-path overlap | Mel-stretch segment overlap (frames). |
| `HIFISHIFTER_ONNX_CHUNK_SEC` | f64 finite `> 0` | 10 | Mel-stretch PCM chunk (s). |
| `HIFISHIFTER_ONNX_OVERLAP_SEC` | f64 finite `>= 0` | 0.1 | Mel-stretch PCM chunk overlap (s). |
| `HIFISHIFTER_ONNX_CHUNK_FRAMES` | usize `> 0` | 512 | Main-path chunk (mel frames). |
| `HIFISHIFTER_ONNX_OVERLAP_FRAMES` | usize `>= 0` | 32 | Main-path overlap (mel frames); 0 = hard concatenation. |
| `HIFISHIFTER_WORLD_F0` | string (lower-case) | `dio` | `dio` or `harvest`; anything else means DIO. |
| `HIFISHIFTER_WORLD_F0_GAP_MS` | f64 | 15 | Short-hole bound (ms); `<= 0` disables. |
| `HIFISHIFTER_WORLD_CHUNK_SEC` | f64 | built-in, min 0.1 | WORLD chunk (s). |
| `HIFISHIFTER_WORLD_OVERLAP_SEC` | f64 | built-in, min 0 | WORLD chunk overlap (s). |
| `HIFISHIFTER_PITCH_CHUNK_SEC` | f64 finite `> 0` | 30 | Streaming pitch analysis chunk (s); a value `<= 0` disables chunking. |
| `HIFISHIFTER_PITCH_CHUNK_CTX_SEC` | f64 finite `> 0` | 0.3 | Chunk context (s). |
| `HIFISHIFTER_PITCH_EDIT_ALGO` | string (lower-case, non-empty) | pipeline default | Pitch-edit algorithm name. |
| `HIFISHIFTER_TAKE_PITCH_UNVOICED` | string (raw) | policy default | Take-envelope unvoiced fill mode. |
| `HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS` | f64 finite | policy default | Max bridged gap (ms). |
| `HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES` | f64 finite `>= 0` | 0 | Ramp length (frames). |
| `HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK` | f64 finite | policy default | Silence peak level, floored at 0. |
| `HIFISHIFTER_STRETCH_SILENCE_RMS` | f32 | built-in constant | Hard-silence RMS after time stretch, floored at 0. |
| `HIFISHIFTER_PCM_CACHE_BUDGET_MB` | u64 `> 0` | process default budget | PCM cache budget (MiB). |
| `HIFISHIFTER_PITCH_CACHE_BUDGET_MB` | u64 `> 0` | PCM budget / 16, min 1 MiB | Clip pitch cache budget (MiB). |
| `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES` | usize | 4096 | Clip pitch cache entries; 0 = unlimited. |
| `HIFISHIFTER_RENDERED_CLIP_CACHE_CAPACITY` | usize `> 0` | 1024 | Whole-clip render cache entries. |
| `HIFISHIFTER_EXPORT_RENDER_CACHE` | flag | render-cache setting | `0\|false\|off\|no` disables export reuse; any other value enables it. |

## Same variable, two parsers

- `HIFISHIFTER_ORT_EP` is read by `ort_ep()` (trimmed, lower-cased, empty = unset; drives EP
  selection and CPU-only mode) and by `ort_ep_raw()` (untrimmed; `nsf_hifigan_onnx::ep_choice`
  reports it in diagnostics and so shows an empty value as an empty string instead of `auto`).
  The two were kept as they were.
- Model-location variables use trimmed + unquoted paths, config/log/models dirs trimmed only, and
  the plugin cache dir and SoundTouch DLL verbatim; each keeps the parsing it always had.
