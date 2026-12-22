# diagnostics.rs

Source: `backend/src-tauri/src/commands/diagnostics.rs`

Diagnostics support commands: log folder access, diagnostics bundle export and frontend error
forwarding.

- `open_log_folder`: Help menu "Open log folder".
- `pick_diagnostics_output_path` / `export_diagnostics`: Help menu "Export diagnostics". The
  dialog opens in a sync command (main thread); packing and the benchmark run on the blocking
  pool so the UI does not freeze.
- `log_frontend_error`: the frontend forwards invoke failures and global exceptions to the backend
  log so that frontend and backend logs share one file and one timeline.

## `FRONTEND_MESSAGE_MAX_CHARS`

`message` is supplied by the renderer and its length is not controlled: a long error thrown in a
loop is enough to write the log up to GB scale (and the diagnostics bundle then grows with it).
The details field already had a cap; the body previously did not.

## `open_log_folder`

The directory source must match the logger. It prefers `logging::log_dir()` (the directory this
session actually writes to) and falls back to `logfile::log_dir()` when file logging is off (same
path resolution).

Tauri's `app_log_dir` is **not** used as the first fallback: this app never writes there. On
desktop it is `%LOCALAPPDATA%\<identifier>\logs`, on Android `<sandbox>/logs`, while the real logs
live in `<sandbox>/files/HiFiShifter/logs`. Pointing the user there opens an empty folder and the
user reasonably concludes "the logs are lost". (It is only a last resort when neither of the two
resolves, which means the app does not even have a config directory, a more serious environment
problem.)

On mobile there is no "open this directory in the file manager" action. What the user really
needs here is the **path** (to copy to us), not an unopenable directory. On Android `open_path`
only fails for app-private directories: `files/` is inside the sandbox, the system file app cannot
see it, and since Android 11 even `Android/data` is hidden. Trying to open it directly yields an
"open folder failed" message while **the path itself appears nowhere**, which is exactly the
information the user needs most. To really take logs out, use "Export diagnostics": it writes into
`Android/media/<pkg>`, visible to file managers and USB (see `platform::paths::export_dir`).

Why `fileEnabled` is reported: an existing directory does not mean there are logs. The user may
have set "log verbosity" to "off", in which case `init_logging` returns immediately and writes
not a byte. Giving only the path would make the user search an empty folder, while the real reason
is "logging is off". `opened: false` means the file manager was not opened and the location was
only reported; the frontend uses it to show the path as copyable text (see `logFolderNotice`).

## `export_diagnostics`

The order is deliberate: write the base bundle to disk first, then run the benchmark. The
benchmark initialises ORT sessions, which may hard-crash on broken GPU/driver environments; even
then the base bundle with the logs is already on disk and the user can still submit it.

A benchmark failure must not fail the whole bundle. The old implementation chained
`append_benchmark` on `and_then`: as soon as the benchmark failed (ORT session could not be
created, model missing, driver error), `export_diagnostics` returned `ok:false` and **the user did
not even get the log bundle**, although the logs are exactly what is needed to debug that error.
Now the benchmark fails on its own, the error is written into the bundle (`error` field of
`benchmark.json`) and the base bundle returns success as usual.

Type names and extensions of the save dialog come from the kernel vocabulary
(`hifishifter_kernel::file_types`), the same table as the plugin side; with two copies, changing
one would give the app and the plugin two different dropdowns for the same export.

## `build_models_info` / `collect_model_files`

"Pitch drawing does nothing" most often comes from vocoder weights missing on the device (not
packed, materialisation failed, or deleted by the system's "clear storage"). The bundle used to
contain only the boolean `runtime.modelLoaded`, which says "not loaded" but not **why**. The
snapshot lists in one go where the directory is, which APK it was extracted from, which entries are
registered, and which files actually exist with their sizes; these three are independent, so a
missing one is identified at a glance.

The recursive model-directory listing (depth up to 3, at most 64 entries) is capped because a
model directory normally has a dozen files; the cap guards against a user stuffing a whole model
tree into `models-user/`, which would inflate the bundle to hundreds of MB while it needs to be
pasteable into an issue.

## `build_memory_info`

Problems like "memory does not drop after importing long audio" can only be located from field
data; including each cache's entry count and byte size in the bundle is much cheaper than trying to
reproduce afterwards. Things to watch: whether `clipPitchCache.totalBytes` is far larger than
`largestEntryBytes` (entry leak), and whether `inflight` returns to zero after a project switch
(analysis thread not exiting).

## `build_mobile_benchmark_json` / `append_benchmark`

`benchmark.json` on mobile is one short run plus an environment snapshot. Its fields have the same
names and meaning as the desktop version (`availableProviders` / `ortBuildInfo` / `cpuMedianMs`
etc.) so downstream parsers need no separate branch per shape; there are only two differences:
`skipped: true` (the full benchmark was not run) and `smoke` (the short run's result).

Why even `skipped` is written: the bundle is **for humans**. A bundle with only `smoke` and none of
the full fields looks like "the export was truncated"; with `skipped` + `reason` it becomes a
**conclusion**: this device has no second inference path to compare.

Mobile does not run the full benchmark: Android / iOS expose only one execution provider, so the
decision space of the full benchmark is always empty there while it costs 80 seconds. A short run
plus an environment snapshot proves that "the model in this bundle can really infer on this
machine" without making the user think the export hung.

## `reveal_in_file_manager`

`reveal_item_in_dir` is a no-op on Android/iOS (see the head of `platform::share`): the call
"succeeds" but nothing happens on screen, a silent failure that the repository forbids. The export
location is already a user-visible place (Android `Android/media/<pkg>/HiFiShifter`, iOS Files app)
and the frontend shows the path directly, which is the mobile "delivery".

## `log_frontend_error`

Single-line folding and char-based truncation moved up to `kernel::logfile::log_field`: the app and
the plugin share one CWE-117 defence, and the length cap is determined by the user-selected level.

Strip the frontend's own prefix: the frontend sends an already formatted line, and writing it again
through the `log` facade would show two timestamps, two levels and two targets (it was 13.5% of the
app log on site). See `logfile::strip_prefix`: only the prefix shape we write ourselves is stripped.

Replay has a budget because a frontend "error, trigger report, error" loop would fill the log. At
most `FRONTEND_REPLAY_MAX_LINES` lines are replayed per process, afterwards only summary lines are
added: nothing is dropped silently and one error does not become ten thousand log lines. The
summary appears on the first suppressed line (the user will not think the log is complete), then
every `FRONTEND_REPLAY_MAX_LINES` lines again.

The target is `frontend`; it used to land under `backend_lib::commands::diagnostics`, so
per-target statistics counted frontend lines as backend (1448 lines on site).
