# settings_store.rs

Source: `backend/hifishifter-plugin/src/settings_store.rs`

Process-wide user settings and frontend preferences of the plug-in. They share one
configuration file with the standalone app.

## Why this is not a field of `EditorSession`

Settings used to hang off the editor session, and that session is created lazily by
`DocumentSession::editor_session()`. So settings existed once **per ARA document**, each
initialized to `UiSettings::default()`: a different REAPER project meant a fresh set of
defaults, and quitting and re-entering reset everything. Settings belong to the user, not to
one project.

## Why `Mutex<Option<..>>` and not `OnceLock`

A `OnceLock` cannot be reset once initialized, but "are settings still there after a
restart?" is exactly the behaviour that most needs testing. The `Option` lets tests drop the
state and reload from disk, simulating a real host restart.

## Why directory resolution differs under `cfg(test)`

This module really writes to disk. If unit tests wrote the real user configuration, a single
`cargo test` would change the developer's own settings, and parallel tests would trample each
other. Tests always use a process-private temporary directory.

## `LOCALE_KEY` / frontend preference keys

Frontend preference keys keep the original `localStorage` `hifishifter.*` strings. No name
mapping: migration needs no table, and a key seen in the browser matches the key in the
configuration file directly.

## `StoreState::load`

The settings are pushed to the process-level consumers once at startup (ONNX session,
stretch defaults, import policy), so those consumers agree with the values on disk. Before
this, the plug-in never called the push functions, so settings such as "default stretch
algorithm" were dead in the plug-in: the value was stored and nobody read it.

## `StoreState::persist_settings`

A failed write is only logged. Not being able to save settings must not make the host process
fail; the session keeps running on the in-memory values.

## `apply_to_process`

Pushes one settings snapshot to the process-level consumers (ONNX session, stretch defaults,
import policy, render cache).

Why async pre-warm is switched off under test: see
`hifishifter_kernel::vocoder_ort_session::set_async_session_prewarm`. A test process has no
shutdown hook (libtest calls `ExitProcess` directly on Windows), so the pre-warm thread is
torn down in the middle of building a session and the whole test binary exits with
`0xC0000005`, even though every case passed. The session is still built lazily on first real
use, so the behaviour covered by the cases is unchanged.

## `REVISION`

The settings revision, incremented on every write. The hot path (every
`workspace_timeline_locked`) reads the plug-in's own musical context, while `settings()`
clones the whole `UiSettings` (many fields). An atomic revision serves as a cache stamp, so
a hit costs one atomic read.

## `save_settings_patch`

Applies a **partial** settings patch and persists it. The merge semantics follow the
standalone app's one-level deep merge (`hifishifter_kernel::editor::settings::merge`). The
frontend sends only the changed fields; replacing by whole top-level key would let unsent
sibling fields fall back to defaults, so changing one switch would lose a batch of settings.

## `lock_param_lines`

Cached value of the "lock parameter lines" setting.

Why a cache: `settings()` clones the whole `UiSettings` (many fields), while this value is
read on every parameter capture and projection. A process-level cache invalidated by
[`revision`] makes the hot path cost one atomic read.

Semantics: `true` (default) = locked: parameters follow the **material** (source-domain
anchoring), so curves move when the host moves or stretches a clip. `false` = unlocked:
parameters stay at their **project position** and moving a clip does not take the curve
along.

Why a log line when the value changes: reports of the form "I thought lock was on" could
previously only be guessed at. The geometry transaction log has a `locked=` reading but not
"when did it change". The line appears only when the value really changes (including the
first read in the process), so it does not flood the log.

## `set_locale`

Remembers the UI language. Why it is written into the frontend preferences instead of a new
field: the frontend already stores the language under the key `hifishifter.locale`. Writing
the same key keeps both sides from diverging, and the language follows the user back to the
standalone app. The plug-in has no native dialogs, so it does not repeat the language
normalization of the app (that step only serves native dialogs).

## `test_support::simulate_restart`

Drops the in-memory state so the next access reloads from disk, equivalent to a host
restart. This is the key test technique of the module: it verifies that settings really hit
the disk and are not merely still in the mutex.

## `test_support::exclusive`

Serializes the tests of this module. `STORE` is a single process-wide state and `test_dir()`
a single directory, and `reset()` clears both. With two tests in parallel, A's writes are
wiped by B's `reset()`, which shows up as a failure like "a key not part of this save was
lost" that looks like a real bug. This is not a problem of the code under test (the process
has exactly one settings store); the tests just need mutual exclusion.

## Tests (`settings_store/tests.rs`)

- `saved_settings_survive_a_restart`: saved settings must still be there **after a reload**.
  Why it is the core test: "save succeeded" used to mean only a write into the in-memory
  mutex, returning `{"ok":true}` with nothing on disk, so every restart returned to factory
  defaults. Persistence means reading the value back across a reload.
- `settings_are_not_scoped_to_a_document`: regression test. Settings used to hang off
  `EditorSession`, created lazily per ARA document, so another REAPER project returned to
  the factory defaults. Now they hang off the process, and `simulate_restart` reloads only
  the disk without rebuilding any session.
- `the_lock_param_lines_cache_follows_every_write`: the cached value must be invalidated by
  revision. Parameter capture and projection read it each time and `settings()` clones the
  whole `UiSettings`; if the revision did not advance the cache would stay at the old value
  forever and toggling the switch would do nothing.
