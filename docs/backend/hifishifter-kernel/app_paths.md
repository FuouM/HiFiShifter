# app_paths.rs

Source: `backend/hifishifter-kernel/src/app_paths.rs`

The single computation point of user-level directories and the shared model library; the
standalone app and the VST3/CLAP plugins all call it.

## Why this single place must exist

"Where user data lives" used to be spread over three places: the app used Tauri's
`app_config_dir()` / `app_cache_dir()` / `app_log_dir()`, the plugin assembled
`com.arounder.hifishifter/HiFiShifter` itself, and the kernel's `logfile` assembled a third
copy. If any one of the two forms computed a directory wrongly, the only symptom was "settings
are not shared" or "the log vanished": no error, only guessing from the user's description.
Now paths are computed in one place and **there is no second place to get it wrong**.

## Target layout

| Purpose | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Settings (roaming) | `%APPDATA%\HiFiShifter` | `~/Library/Application Support/HiFiShifter` | `$XDG_CONFIG_HOME/HiFiShifter` |
| Local data | `%LOCALAPPDATA%\HiFiShifter` | `~/Library/Application Support/HiFiShifter` | `$XDG_DATA_HOME/HiFiShifter` |
| Cache | `%LOCALAPPDATA%\HiFiShifter\cache` | `~/Library/Caches/HiFiShifter` | `$XDG_CACHE_HOME/HiFiShifter` |
| Logs | `%LOCALAPPDATA%\HiFiShifter\logs` | `~/Library/Logs/HiFiShifter` | `$XDG_STATE_HOME/HiFiShifter/logs` |
| WebView profile | `%LOCALAPPDATA%\HiFiShifter\EBWebView` | Tauri default | Tauri default |
| Shared model library | `%PROGRAMDATA%\HiFiShifter\models\<version>` | `/Library/Application Support/HiFiShifter/models/<version>` (unified pkg) | `$XDG_DATA_HOME/HiFiShifter/models/<version>` or `/usr/local/share/HiFiShifter/models/<version>` (unified package) |

## Why the directory is `HiFiShifter` and not the identifier

`com.arounder.hifishifter` is the **identity** (installer, signing, update source, WebView
data directory ownership) and is invisible to users; when users look for their files in the
file manager they see `%APPDATA%\HiFiShifter`. The historical layout used the identity as the
directory name, so users got a reverse-domain string. That layer disappears in the v2 layout
while **the identity itself is unchanged** (changing it would mean a different product).

## Why macOS settings and local data share a directory

macOS has no Roaming/Local split; `Application Support` is the common home of both. Splitting
it into two directories would only create a second place users never find.

## What happens to the old layout

See `crate::app_paths_migrate`: each of the two hosts runs a one-time migration very early at
startup, moving `com.arounder.hifishifter\...` to the new root.

## `PRODUCT_DIR`

Unrelated to `bundle.identifier`: the identifier is the **identity**, this is the
human-facing directory name.

## `CONFIG_DIR_ENV`

Why it must exist: unit tests of the plugin and the kernel run on any machine. If they wrote
the real user configuration, one `cargo test` would change the settings of whoever runs it,
and parallel tests would trample each other. With this variable each test points at its own
temporary directory, which makes the persistence logic testable.

## `LEGACY_IDENTIFIER`

Only for **migration** and **read-time remapping**: in the new layout it no longer appears in
any path.

## `home_dir`

Why Android is excluded: every call site of this function sits in the macOS / iOS / non-Apple
Unix branches; Android uses the `TMPDIR` anchor (see `android_sandbox`) and needs none of
them. Leaving only `not(windows)` would give the Android build a "function is never used"
warning, and warning noise hides real problems.

## `ios_container`

Why `HOME` is the container root here: on iOS the `HOME` of each app process is redirected by
the sandbox to `.../Data/Application/<UUID>`, not `/var/mobile`. So the existing
`Library/...` assembly **holds unchanged**, only the root's meaning changes from "user home"
to "app container". That is what we want: settings go to `Library/Application Support`, the
cache to `Library/Caches`, logs to `Library/Logs`, identical to macOS, and the two Apple
platforms need no separate explanation.

## `android_sandbox`

Why not read `HOME`: on Android `HOME` is usually **not set at all** (the process uid has no
passwd entry). This file used to send Android into the XDG branch and compute `None`, so
`apply_app_directories_override` could only fall back to Tauri's default directories.

Why `TMPDIR` alone cannot be trusted: it is indeed the cheapest anchor (the Android runtime
usually sets it to `<sandbox>/cache` for app processes), but **not every version and device
has it**. On some devices the variable is missing or points at `/data/local/tmp` (the shell's
temporary directory, not writable by apps). Then the sandbox root is computed wrongly or not
at all, with the symptoms "settings revert after restart" and "the log menu opens an empty
directory", two things that look unrelated.

So there are two sources, and **each must be validated**:

1. the parent of `TMPDIR` (its shape must be `<sandbox>/cache`);
2. the package name from `/proc/self/cmdline` plus this process's uid, giving
   `/data/user/<userId>/<pkg>`.

Why validate that "this directory is ours": `/data/local/tmp` exists and is a directory but
belongs to the shell (uid 2000) and apps cannot write to it. Checking the uid fails **here**
instead of seconds later in some save action with an error unrelated to the path.

## `sandbox_root_from_tmpdir`

Why the `test` condition: it is only used on Android and in unit tests; without it a desktop
build would carry a dead_code warning, and warning noise hides real problems.

Why not "use `TMPDIR` as is": the old implementation took any `TMPDIR` not matching `*/cache`
as the sandbox root. With `/data/local/tmp` it computed `/data/local/tmp/files/HiFiShifter`,
a directory that can never be created, and the error only showed up much later as "save
failed".

## `package_name_from_cmdline`

Why strip the `:` suffix: Android renames processes (`<pkg>:service`, `:remote`), but the data
directory is computed from the package name only.

## `android_package_sandbox`

A sandbox root that does **not depend on any environment variable**. Android's uid rule is
uid = userId * 100000 + appId, so a work profile (user 10) is computed correctly too, which
the `/data/data` form (pointing at user 0 only) cannot cover.

## `is_our_directory`

When the owner of `/proc/self` cannot be read the check does **not veto**: better to accept a
directory that may not be ours than to declare the whole sandbox dead because of one failed
stat, which would make every setting unsavable with a symptom ("revert after restart")
unrelated to this code.

## `config_dir`

On Android `files/` is the layer that is app-private, removed on uninstall and needs no
permission, the closest to the desktop `APPDATA`.

## `local_data_dir`

Local data covers PCM staging, captures, transfers, the plugin notepad and so on.

Why `%TEMP%` cannot be used: the WebView2 user data directory and the PCM staging used for
rendering once lived in the system temp directory, and that is more than a "temporary" issue:

- Windows disk cleanup deletes content under `%TEMP%` **during a session**; deleting the user
  data directory of a running WebView2 is a crash risk, not only "settings lost";
- `%TEMP%` may be pointed by policy at a RAM disk or a directory rebuilt at each login.

Under the local data directory the lifetime of these files is ours to decide.

On iOS it shares a home with `config_dir`: mobile has no "roaming", and splitting adds one more
possibility for "where are settings actually written".

## `cache_dir`

Why separate from local data: these files are **derived**; deleting them only makes things
slower and loses nothing. As an independent layer, users and system cleaners can safely
"clear the cache" without guessing which sub-directories of `HiFiShifter\` may be touched.

## `shared_data_dirs`

Why Windows gives only one: the merged installer runs as administrator; `%PROGRAMDATA%` is
readable by standard users and writable by an elevated install. Writing models into
`%LOCALAPPDATA%` would, under "standard user + admin password" elevation, land in the
administrator's profile, and the standard user who actually runs the plugin could not read
them.

Why mobile has no shared library: "shared" presumes **several processes** on one machine
reading the same read-only payload (the standalone app plus plugins). Mobile has a single
process and the models ship inside the app sandbox; there is no candidate path, so the empty
list is the fact.

The Windows branch falls back to `ProgramData` on the system drive when `PROGRAMDATA` is
missing (minimal test environments may have no environment block), so the shared library path
does not simply vanish.

## `local_data_subdir`

Why keep the temp-directory fallback: when `LOCALAPPDATA` is missing it is better to use the
temp directory than to keep the plugin from starting. A session that runs but cleans up
imperfectly beats a window that does not open.

## `LegacyRoot`

Serves two things: the one-time migration (`app_paths_migrate`) and the read-time remapping
of historical absolute paths in projects (`project::resolve_source_paths_on_open`). Both must
use the **same** mapping, otherwise "migration moved to A while remapping points to B", and the
symptom is missing material when an old project opens.

## `legacy_roots`

Why `unused_mut` is allowed: every `push` sits in a platform cfg block, and mobile (Android /
iOS) has no historical layout: it never shipped an old version and the sandbox has none of the
`%APPDATA%` or XDG shapes. So the `mut` has no user on mobile targets. Returning an empty list
is the answer itself: migration and read-time remapping become no-ops instead of scanning the
sandbox for paths that do not exist.

## `remap_legacy_app_path`

Why read-time remapping: project files store **absolute** paths (`take.source_path`); after
migration moves material, old projects point at non-existent locations and the user sees
"material missing" although the file is on disk. Only a **read-time** mapping is done, no
write-back: the path updates naturally on the next save, and before that opening an old project
behaves exactly as before.

Hit conditions and results:

- the path is under one of the old roots of `legacy_roots()` and the mapped file **exists**:
  return the new path;
- an old root is hit but the new location lacks the file: `None` (keep the original path and
  take the existing "missing file" flow);
- no old root matches (the user's own material path): `None` (touch nothing).

## `remap_with`

The **pure** implementation of `remap_legacy_app_path`, with the old roots supplied by the
caller, so unit tests can build any old/new layout in a temporary directory instead of
changing process-level environment variables (which would make parallel cases trample each
other).

## `strip_prefix_ci`

Strips a prefix component by component; case-insensitive on Windows (the case of user
directories varies with the system language). It is `pub(crate)` because
`media_paths::rebase_path` uses the same comparison rule; otherwise "paths migration
recognizes" and "paths relocation recognizes" would diverge in case.
