# mod.rs

Source: `backend/src-tauri/src/state/mod.rs`

Timeline state: the pure data model (re-exported from `hifishifter-kernel`) and the runtime
container `AppState` (in `app.rs`).

## Why the module is split

`state.rs` used to be a single 11826-line file that mixed the pure data model with the runtime
container `AppState`. `AppState` holds Tauri handles and device-layer handles, so every
dependency closure starting at `state` was polluted by non-kernel modules. That was the root
cause of the kernel extraction hitting a wall (measured: the closure starting at `mixdown` pulled
in `project` / `notebook_assets` / `hfspeaks_v2` / `temp_manager` / `media` / `recording` through
`state`, 43 modules / 2.57 MB in total).

Splitting into several files behind one re-exporting `mod.rs` keeps **every existing
`crate::state::X` path unchanged** (the general kernel-move technique: move the content, wire
the paths).

## The split, in three steps (all landed)

1. Directory-ization: `state.rs` became `state/original.rs`, with zero rewriting.
2. Cut: `AppState`, `RuntimeState`, `WaveformInflightGuard`, `SourceFileCheckItem`, their
   `impl`s, and the 3 tests that depend on `AppState` moved into `app.rs`; the rest (`Clip` /
   `Track` / `TimelineState` / `ClipTake` / history ...) was `model.rs`.
3. The model then moved on to `hifishifter-kernel` (which knows nothing about Tauri). This module
   only re-exports it, so paths such as `crate::state::Clip` need no change on the app side.
