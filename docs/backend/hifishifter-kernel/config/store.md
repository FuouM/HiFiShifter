# config/store.rs

Source: `backend/hifishifter-kernel/src/config/store.rs`

## `AppConfig::frontend_prefs`

Frontend preferences (the former `hifishifter.*` keys of `localStorage`).

Why an independent top-level field and not inside `ui`: the frontend reads and writes these
values only as strings and their shape is not constrained by `UiSettings`. Putting them in
`ui` would require a `BTreeMap` in `UiSettings`, while the merge whitelist of
`save_ui_settings` (`DEEP_MERGE_KEYS`) merges sub-keys per object, so a partial save of a few
keys would wipe the other preferences as a whole. An independent field keeps the two write
paths from interfering: `ui` is managed by `save_ui_settings`, this one only by the KV
commands.

Why they moved to the backend: they used to exist only in the WebView `localStorage`, and the
plugin window's WebView2 user data directory is a **per-process** temporary directory, lost
when REAPER exits (even "the last chosen language" could not be kept). In the config file
both forms share one copy, and the look and shortcuts the user tuned in the app take effect in
the plugin directly. The key names keep the original `hifishifter.*` strings, so migration
needs no mapping table and the keys seen in the browser can be matched directly.

## `AppConfig::migrated`

Config migration at the read boundary (idempotent). It lives here and not in
`RenderCacheSettings::normalized()`: the latter is the value-clamping function run on every
read and write, and a one-time migration inside it would keep overwriting a user's later
explicit choices. At `load_config` **every** reader (`get_ui_settings`, the baseline of
`save_ui_settings`, export/backup settings ...) sees the same migrated value, and the
migration result is persisted naturally with the next save.

## `CONFIG_WRITE`

In-process serialization lock of config read-modify-write. Every `save_*` is `load_config` ->
change **one** field -> write the whole back. When two callers interleave (Tauri commands run
on a thread pool, so concurrency exists inside one process), the later write loses the
earlier change, which users see as "the setting I just tuned changed back by itself".
Cross-process serialization is added by `acquire_config_file_lock`; both layers are needed.

## `acquire_config_file_lock`

Cross-process config write lock: an **exclusive file lock** on `app_config.json.lock` in the
config directory.

Why the in-process Mutex is not enough: the standalone app and a plugin inside a DAW are two
processes (the normal shape of the product), and when both read-modify-write at once the later
writer overwrites the fields the other just wrote with the snapshot from its own load: the
"occasional, unreproducible" setting-loss report. The file lock serializes the
read-modify-write of the two processes. The lock file lives in the same directory and follows
the same user config. The lock goes through `File::lock` (`LockFileEx` on Windows, `flock` on
unix) and adds no dependency; the lock file itself is never read or written and is only the
object the lock hangs on, it exists with the config directory and needs no cleanup.

Failure semantics: some file systems do not support locks (certain network volumes): log and
continue, degrading to behaviour without a cross-process lock instead of failing the settings
save outright.

## `update_config`

One read-modify-write inside the two serialization locks; every `save_*` goes through it and
none does its own `load_config`. The file lock is taken **before** the load and released when
the function returns, so another process's write cannot slip in between load and save. The
in-process Mutex stays outside: concurrent writes in one process need not each open a file
handle.

## `update_ui_settings_with`

One read-modify-write of the UI settings inside the two locks, returning the final value
written.

Why not "caller load -> merge -> `save_ui_settings`": the merge baseline (load) would then be
read **outside** the file lock, and the UI fields the plugin process saved in between would be
overwritten by this process's old snapshot, exactly the "occasional, unreproducible setting
loss" the file lock exists to remove. `f` receives the **current** `cfg.ui` inside the lock
(not the snapshot from when the caller started) and returns the value to write back; the
return value carries the final value back to the caller for the in-process cache and for
"what really changed this time" detection.

The closure of `update_config` is always called once, so `result` is always `Some`. The
fallback fails explicitly instead of falling back to `load_ui_settings`: the latter would drop
this patch entirely and still answer `ok: true` to the frontend (the user sees "saved" but the
value did not change), which is harder to diagnose than an error.
