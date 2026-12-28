# resource_root.rs

Source: `backend/hifishifter-plugin-core/src/resource_root.rs`

Resolves the resource root by plugin format (D9).

VST3 / macOS CLAP / AU are bundles (`Contents/Resources`); Linux CLAP is a single file (sibling
`HiFiShifter-resources`). The Windows installer build is the exception: the common CLAP plugin
directory should hold only the single `.clap` file, so resources go to a machine-wide shared
directory (`HiFiShifter\plugin-resources` under the ProgramData folder, see
`shared_plugin_resources`). The model directory is handed over to `model_store`; this module
only answers paths.

## `ResourceLayout`

The CLAP layout varies by OS: macOS is a bundle (`Contents/Resources`), Linux and Windows are
single-file modules (sibling `<stem>-resources`). The rule lives here and is not scattered over
the entry points, because two places consume it: the module entry registers the layout, and
tests assert it.

## `shared_plugin_resources_at`

Where the Windows installer writes the plugin resources.

Why not in the CLAP directory: the common CLAP directory under Program Files is shared by the
whole machine, and by convention only `.clap` files themselves belong there; other vendors'
plugins are installed there too. Putting our own `frontend/` and `models.json` next to them
would show the user a pile of files with no visible owner, and deleting would give no clue
whether they may be touched. With the shared directory, the CLAP directory holds only the one
entry `HiFiShifter.clap`.

Why the sibling directory is still checked first: manual copies and portable packages are
self-contained (`HiFiShifter.clap` plus a sibling `HiFiShifter-resources`). That copy must win,
otherwise the user could not run the set after copying it elsewhere. The shared directory is
only the fallback of the installer build.

## `shared_programdata_root`

The system folder API answers first. `PROGRAMDATA` can be missing or empty in a stripped environment (a
test host, a service), and an empty `SystemDrive` would make a relative path, so both are only
fallbacks. Without them a CLAP installed to the shared directory would give the host a blank window.

## `resource_candidates`

Order: the module's own root (bundle, or sibling `<stem>-resources`), then the Windows machine-wide shared
directory. `frontend/` and `models/` are resolved separately, and a failed lookup names every candidate
and what was wrong with it.

Only a successful lookup is cached: resources installed while the host is open then work without a
restart.

`HIFISHIFTER_PLUGIN_SHARED_RESOURCES` replaces the shared directory (absolute paths only), so the install
check does not read the real ProgramData.

## Tests

- The bundle versus single-file rule: a wrong value here does not raise an error, it produces a
  blank window.
- Installer build: the CLAP directory holds only the `.clap`, and resources land in the shared
  directory. The path must match the installer's `HFS_CLAP_RES_DIR` verbatim, otherwise the
  plugin window is blank.
- Fallback order: no dependence on the real environment; only the same fallback order as
  `app_paths::shared_data_dirs()` is pinned. With `PROGRAMDATA` on a real machine it is used;
  otherwise the path at least lands in ProgramData on the system drive, never an empty path.
