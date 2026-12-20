# mod.rs

Source: `backend/hifishifter-kernel/src/render_cache/mod.rs`

Render cache persistence. Whole-clip render results (`RenderedClipCacheEntry`, plus the breath
noise stem) held in process memory are written to disk keyed by content hash, so "reopening a
project" does not have to re-synthesise unchanged clips.

Note: the tension variant (`DeprecatedTension`) is deprecated. Tension moved into the vocoder and
is produced together with the `Rendered` entry, so no separate kind is needed; the discriminant is
kept only for compatibility with old files.

## Three iron rules (read before changing this module)

1. **The audio callback never reads disk.** Disk fallback may only happen inside the render loop
   (`render_background_pass` in `commands/playback.rs`). `build_snapshot` looks up the in-memory
   cache under a lock; any change that introduces I/O there would stall the audio thread.
2. **Memory invalidation is not disk invalidation.**
   `crate::synth_clip_cache::invalidate_clip_all_caches` only clears memory. Disk entries are
   invalidated naturally by **key changes** (old files are reclaimed by capacity / age), so the
   full invalidation done when a project is opened does not destroy this feature.
3. **Writes never block rendering.** The render thread only enqueues (see `writer`); failures
   degrade silently.

## Correctness

The key is produced centrally by `crate::synth_clip_cache::compute_rendered_clip_hash` (source
identity, renderer, pipeline fingerprint, time and source window, curves, formant, take, ...).
The file header additionally stores `param_hash` and the sample rate for a second check: prefer
declaring a file corrupt and re-rendering over ever using a wrong entry.

## `SkipReason`

Rejections for persistence used to be completely silent: the product entered the in-memory cache
and playback was fine, but it never reached disk, so every project reopen re-synthesised it.
Measured on one 465-clip project, 37.6% of the clips were in this state, with no clue in the log
or UI. Making the reason a first-class value lets the same class of problem prove itself in the
log of a single pass.

### `SkipReason::NonFinite`

Why this is a hard gate: the vocoder's STFT/ISTFT and ONNX inference both have paths that can
produce NaN (the contract in `seam.rs`), and once NaN reaches disk it is **permanently
poisoned**: after a restart `load_rendered` still hits it, and export (the MP3 encoder is not
NaN-safe) breaks too. Production-side sanitising (`sanitize_finite_in_place`) makes the product
finite; this gate **proves** it. Any new production path that has not been sanitised stops the bad
product here instead of letting it reach disk.

## `payload_is_finite`

Why a pure function: the `store_*` gates need to be unit-testable. Calling `store_rendered`
directly would really enqueue to disk (Immediate mode) and pollute the session admission
counters. The criterion itself ("NaN on disk = permanent poison") deserves a regression test that
does not depend on global state.

## `SESSION_SKIPPED`

The array length used to be hard-coded to 6: adding a reason would not change it and
`note_skipped` would panic on an out-of-bounds index. The type now follows `SkipReason::ALL.len()`,
so a missing initializer is a compile error.

## `admit`

Criteria:

1. **Switch**: off rejects everything.
2. **Empty product**: 0 frames / 0 sample rate is meaningless (the file header rejects it too).
3. **Size floor** (`RuntimeSettingsSnapshot::min_entry_bytes`): the main admission criterion. It
   maps directly to "is this product worth a file"; factory value 4 KB.
4. **Duration floor** (`RuntimeSettingsSnapshot::min_clip_secs`): **default 0 (off)**. Duration is
   weakly correlated with render cost and strongly with storage cost, so using it as a gate drops
   the short clips with the best cost/benefit (see the measured data at
   `config::RenderCacheSettings::min_clip_secs`). Kept only for users' explicit older
   preferences.
5. **Size cap / reserved disk space**: capacity protection.

Order matters: cheap deterministic checks first (switch / empty), then size, and only last the
disk probe (`available_disk_bytes` is a system call), so most rejections pay no I/O cost.
