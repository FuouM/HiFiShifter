# soundtouch.rs

Source: `backend/hifishifter-kernel/src/soundtouch.rs`

FFI wrapper around the SoundTouch Windows DLL (`SoundTouchDLL_x64.dll`) for time stretching. Only
pitch-preserving time stretching is handled, so it always uses `rate = 1.0`, `pitch = 1.0` and
`tempo = 1.0 / time_ratio`.

## Run-time loading instead of a link-time `#[link]`

Why the change was needed: `#[link(name = "SoundTouchDLL")]` requires the DLL to be resolved at the
moment the host calls LoadLibrary, and Windows searches only the **host directory** (not the plugin
module directory). VST3 solves this with the loader shim's `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` plus a
copy in the same directory, and the standalone app puts the DLL next to the exe; CLAP is a
single-file module in the shared directory and cannot put a same-named DLL there. Historically
that forced the default features of `hifishifter-plugin` to be turned off for CLAP, which also
turned off `onnx`, so `fcpe_onnx` degraded to a stub: after a capture the pitch analysis only
produced levels, F0 stayed empty, no original line appeared and the render gate timed out after 60 s
of pending. Three formats built three different pieces of code, which is the root of breaking
"uniqueness".

After unification: all formats compile **the same** module with the same degradation logic; the
only difference left is the deployment fact "is the DLL present": if so it is loaded, otherwise
`is_available() = false`, and the existing Signalsmith / linear fallback of `time_stretch` takes
over (the default algorithm is Signalsmith anyway, statically linked and always available).

Why only absolute paths are accepted: a bare file name goes through the OS default search order
(the current directory and PATH come before System32), so a same-named DLL next to a project opened
from the download folder would be loaded first (CWE-426/427, the same discipline as NVML in
`gpu_info.rs`). Candidates come only from explicit environment variables, or the **packaging
layouts** under this module's own directory (see `PACK_LAYOUT_DIRS`: NSIS / AppImage / .app /
single-file CLAP).

## `PACK_LAYOUT_DIRS`

Location of the library in each packaging layout (relative to the binary's directory). A by-name
dlopen at run time goes through the OS search order first (current directory / PATH before the
system directory, CWE-426/427), so the absolute-path candidates must cover every deployment shape;
rpath does not help here (AppImage's linuxdeploy replaces the whole RUNPATH with patchelf, and a
macOS .app does not rely on it). A missing entry is not a crash but a silent degradation with
`is_available() = false`, and the user only feels "the pitch-shift quality changed".

## `shared_plugin_resource_candidate_at`

The Windows installer build: plugin resources are **not** in the shared CLAP directory but in the
machine-wide shared directory (under the ProgramData root, the same root as the shared model
library). Why a separate candidate: once the CLAP directory holds only one `.clap` file, there is no
`HiFiShifter-resources` next to the module; without this candidate an installed CLAP silently
degrades to Signalsmith, with no error and no crash, only a changed pitch-shift quality.

## `shared_programdata_root`

Same fallback chain as `app_paths::shared_data_dirs()` and `plugin_core::resource_root`: when
PROGRAMDATA is missing, the ProgramData directory on SystemDrive, and last a fixed default. A missing
candidate here shows up as the installed CLAP silently degrading to Signalsmith, without an error.

## `module_dir`

Why the address of a function in this module is used: `current_exe()` returns the **host** path
inside a plugin. Taking the address of a function of this module and looking up the loaded module is
the only way that works for all of VST3 / CLAP / App (the same discipline as
`editor::resources::module_path`).

## `is_available`

Why it is no longer constant true: in the link-time era `#[link]` guaranteed the DLL was there (the
process could not even start without it). With run-time loading "unavailable" is a **normal**
deployment fact (there is no such DLL next to a single-file CLAP). It must be reported truthfully so
that `time_stretch` can fall back to Signalsmith rather than run SoundTouch with a null handle and
fail.
