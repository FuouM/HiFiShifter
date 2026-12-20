# ort.rs

Source: `backend/hifishifter-kernel/src/ort.rs` (+ `ort/`)

Plumbing the ONNX model modules (`nsf_hifigan_onnx`, `hnsep_onnx`, `fcpe_onnx`) share. Each model
keeps only its own I/O, digest checks and path rules; the session lifecycle lives here. The
session builder itself (EP choice, smoke test, build lease) stays in
[`vocoder_ort_session`](vocoder_ort_session.md). `GAME` loads four sessions keyed by directory and
does not use this module (see below).

The module is named `ort` like the external crate. That is fine: inside the crate `ort::...`
paths in any other module still name the external crate; only the crate root would be ambiguous
and it names no `ort::` path.

| File | Role |
| --- | --- |
| `init.rs` | `ensure_ort_init` (backend registration + one ORT environment), `ensure_ort_init_logged` (NSF-HiFiGAN: also logs ORT info and the available providers once) |
| `shared_session.rs` | `SharedSession<T>`, see [ort/shared_session.md](ort/shared_session.md) |
| `prewarm.rs` | `PrewarmState`: background prewarm claim, cached verdict, one-shot "unavailable" log |
| `model_resolve.rs` | dev-tree / executable-relative model directory lookup |

## `ensure_ort_init` vs `ensure_ort_init_logged`

Before the extraction each model had its own `OnceLock`. Committing the environment is idempotent
(`commit()` returns false when another module already did it), so one `OnceLock` serves all. The
provider probe (`diagnose_available_providers`) is not free (it registers GPU EPs on temporary
builders), so only the NSF-HiFiGAN entry points keep it, once per process, as before.

## `PrewarmState`

`is_available()` must stay read-only and never build a session: it reads the cached verdict of the
background prewarm. `finish(None)` (the build lease was busy, which is not a verdict, see
`prewarm_verdict`) releases the start claim so a later `ensure_background_prewarm` retries.

## Model lookup

The lookup order is the same as before the extraction: explicit environment file, then the model
directory registered by the host (`model_paths`), then the environment directory, then the default
guess. The default guess searches the kernel crate's `resources/models/<model>`, then the app
crate's `resources/models/<model>` (what packaging ships; without it the kernel's own tests would
fail on "model not in the kernel dir"), then `models/<model>` next to the executable (release /
portable layout; `CARGO_MANIFEST_DIR` points at the build machine in release builds). FCPE also
checks `fcpe.onnx` at the repository root between the dev-tree and the executable locations.

## GAME is not on `SharedSession`

`game_onnx` loads four sessions (`encoder`, `segmenter`, `estimator`, `bd2dur`) into a private cache
keyed by model directory and loads them while holding the cache lock. It takes no build lease and
has no generation-retry loop. Moving it onto `SharedSession<T>` would change that protocol
(single-flight lease, container lock not held across the build), which is a behavior change, not a
refactor, so it is left alone.
