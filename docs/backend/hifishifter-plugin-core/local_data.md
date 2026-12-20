# local_data.rs

Source: `backend/hifishifter-plugin-core/src/local_data.rs`

The user data root the plugin process can write to.

## Why core computes this path too

The CLAP shell deliberately does not depend on the inference kernel (see the crate docs), but
the WebView2 it embeds must have a user data directory that the current user can write to. The
module itself sits in the shared system CLAP folder under Program Files, and writing the
profile next to the module would stop the browser process from starting at all (the host shows
"Microsoft Edge cannot read and write to its data directory" and the window is blank).

## Why it is not a second implementation

The rules agree item by item with `hifishifter_kernel::app_paths`:

- Windows: the per-user local application data folder plus `HiFiShifter\<name>`, falling back
  to the `AppData\Local` folder under the user profile when `LOCALAPPDATA` is missing.
- macOS: the user `Library/Application Support/HiFiShifter` folder.
- Linux: the XDG data home, `.local/share` under the home folder by default.

The product directory name is taken straight from [`crate::CLASS_NAME`] (the same value as
`app_paths::PRODUCT_DIR`). Drift is guarded from both sides by
`tests/local_data_paths_agree.rs` in `hifishifter-plugin`.

## Why a missing variable falls back to the temp directory

When the path cannot be resolved, a temp directory with imperfect cleanup is better than a
plugin window that cannot open. This is the same trade-off as in the kernel.

## `local_data_dir`

The platform default local data directory: the root for caches and temporary working files,
not the roaming configuration directory.
