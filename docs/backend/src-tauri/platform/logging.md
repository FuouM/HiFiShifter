# logging.rs

Source: `backend/src-tauri/src/platform/logging.rs`

Log initialisation for the mobile surface.

## Why this layer exists

Desktop logging is initialised by `main.rs`, but mobile **has no `main.rs`**: the Tauri
mobile entry is `run()` in `lib.rs` (`#[cfg_attr(mobile, tauri::mobile_entry_point)]`) and
`main.rs` is not linked at all. Mobile used to have no log line at all: no directory, no
logger, no panic hook. With nothing to look at when users report a problem, this was the
most easily overlooked and costliest part of the mobile port.

## Why idempotent

On the desktop path `main.rs` has already initialised logging once; the call in `run()` is
a fallback so that every start path (tests, future CLIs) is covered. `log::set_logger`
returns `Err` the second time, so a `Once` is used instead of relying on its own tolerance.

## `init`

Mobile has no command-line arguments (`std::env::args()` only holds the executable name),
so the default tier applies and logs go to `app_paths::log_dir()` (Android
`files/HiFiShifter/logs`, iOS `Library/Logs/HiFiShifter`). The "where are we" line is
visible with `adb logcat` on Android and is the only first-hand clue when the app starts
but shows a white screen.

## `log_dir_for_export`

On desktop "open log folder" is meaningful (the file manager can locate it); mobile has no
such action and the user can only export the logs. This function answers only the
directory; how to hand it over is the job of `share`.

## `set_choice`

Desktop `--log-file` semantics do not apply on mobile; an explicit entry is kept for a
future setting. Only the first initialisation takes effect (`Once`); changing the tier at
run time uses the existing `log_settings` channel.
