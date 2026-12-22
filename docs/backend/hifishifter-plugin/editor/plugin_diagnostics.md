# plugin_diagnostics.rs

Source: `backend/hifishifter-plugin/src/editor/plugin_diagnostics.rs`

The slim plugin-side diagnostics export: logs, build identity, runtime and host version.

## Why a slim version

The full App diagnostics package automatically runs an inference device benchmark (20-60 seconds)
and enumerates GPU/DML devices. A diagnostics package is something the user exports on the spot when
reporting a problem, and putting an inference action that waits a minute inside it is not suitable:
the user wants the logs at once.

The benchmark itself is available in the plugin: it has its own entry (Options, Inference device,
Run benchmark), the user clicks it deliberately, there is a clear "running" indication, and the
kernel side has its own single-flight lock lease and smoke-test timeout convergence. What is slim is
only that the package does not run it automatically, not that the plugin does not support it.

## Why it is here and not in `commands.rs`

Packing touches the file system and zip, while the dispatch of `commands.rs` runs on the actor
thread and only handles pure data commands. This is called by the UI thread (the save dialog needs an
HWND and the host version needs the host object).

## `write_package`

`system_info` is assembled by the caller because it needs the host version and renderer diagnostics,
which only the UI thread can get; this function only puts the JSON and logs into the zip.

The ARA capability reading is added at packing time: "does the host treat this plugin as an ARA
plugin" is the most often asked and hardest to self-prove question in reports. Hosts such as REAPER
use the old draft ID and do not query the entry-level factory, so looking at factory query records
alone would misjudge "ARA unsupported". The package gives the handshake reading of the shared layer
directly instead of leaving the reader to guess whether the plugin was installed correctly.

The two log families (the plugin's own and the App's) share one directory (see `diagnostics.rs`) and
are often read together when something goes wrong.

## Test note

The package must really be read back: the most common zip writing errors are "entry name right but
content not on disk" or "only finish, no flush". Only reopening the archive proves the file the user
gets is usable.
