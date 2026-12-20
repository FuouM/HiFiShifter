# log_policy.rs

Source: `backend/hifishifter-kernel/src/log_policy.rs`

Single source of truth for log verbosity.

## Why it must live in the kernel

The same code runs in three process shapes (standalone app / VST3-ARA / CLAP). In the past the
app's `logging.rs` and the plugin's `diagnostics.rs` each carried their own level parsing and
their own built-in default, while the five-language manual said `info` throughout. When a user
picks a level, "what the four levels are", "who overrides whom" and "which channels must be
closed after a change" have to be answered in one place; otherwise the help menu is only a
control that looks clickable.

## Why not hot-swap with `log::set_logger`

The logger is a process-wide singleton that can be installed successfully only once (the
plugin even fails outright when the host has already installed one). A runtime level change can
only change `log::set_max_level` and the atomic that every sink reads. This module's `CURRENT`
is that atomic.

## Why this file does not depend on Tauri / React / settings_store

Log initialization runs before the Tauri setup and before the frontend store, and for the
plugin even before the DLL's component creation (see the ordering constraint in
`app_paths_migrate`). Policy reading may depend only on `log`, `serde`, the standard library
and `app_paths`.
