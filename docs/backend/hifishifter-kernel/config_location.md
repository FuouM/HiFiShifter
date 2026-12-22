# config_location.rs

Source: `backend/hifishifter-kernel/src/config_location.rs`

User config directory resolution: the standalone app and the ARA plugin must land in the
**same directory**.

## This module only forwards now

The **single** computation point of paths is `crate::app_paths`: it defines the five roots
(settings, local data, cache, logs, shared library) and gives one table for the three
platforms. This module keeps the existing public function names (`default_config_dir` /
`resolve` / `local_data_subdir` ...), so no call site changes, but **no second
implementation** can drift.

## Why it matters

The app gets paths through Tauri, while the plugin has no Tauri (the dependency-tree guard
forbids it). The plugin used to persist nothing at all: settings were memory-only, and
another REAPER project or one restart brought back factory defaults. Letting the plugin
"guess" a path does not work either: a wrong guess means two sets of settings, and the
appearance and shortcuts the user tuned in the app would all be void in the plugin. Paths are
computed in one place and both hosts call it.

Per-platform results: see the `crate::app_paths` page (Windows `%APPDATA%\HiFiShifter`, macOS
`~/Library/Application Support/HiFiShifter`, Linux `$XDG_CONFIG_HOME/HiFiShifter`).
