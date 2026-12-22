# clap_exports.rs

Source: `backend/hifishifter-clap/tests/clap_exports.rs`

Export-symbol gate of the CLAP artifact: `clap_entry` is the only dynamic-library entry the host must
be able to find.

## Why the artifact is built and then inspected

`cargo test` only produces an rlib test binary, never the cdylib; as with `vst3_exports.rs`, run
`cargo build -p hifishifter-clap` first.

## `is_system_module`

- The editor window code (`editor/gui/windows.rs`) uses GDI on purpose: the window class background
  brush (`CreateSolidBrush`), monitor detection (`MonitorFromWindow`) and docked positioning
  (`ClientToScreen`). `gdi32.dll` is at the same level as user32 and every Windows has it; shipping it
  with the package would be wrong.
- The statically linked part of ONNX Runtime's DirectML execution provider is, like d3d12 / dxgi, a
  Windows system component (built into Win10 1903+ / Win11, present in System32) and not a third-party
  DLL shipped by this product; the system resolves it when the host loads the `.clap` by absolute
  path. Why CLAP imports it now: onnx was once turned off together to avoid this import, at the cost of
  `fcpe_onnx` degrading to a stub: pitch analysis after capture produced only DYN levels, F0 stayed
  empty, the original line never appeared and the render gate stayed pending for 60 s. A real F0 is
  more important than one system import fewer.

## `the_clap_module_imports_nothing_beyond_system_libraries`

The CLAP module is a **single-file** artifact: apart from system libraries it must not import any DLL.

Why stricter than VST3: the `.clap` is distributed next to `HiFiShifter-resources`, with no third-party
DLL beside it. One link-time dependency (the former `vslib_x64.dll`) makes the host's `LoadLibrary`
fail outright, without a single line in the log.

## `the_clap_module_never_exports_vst3_entry_points`

Before the shell extraction, VST3's module entry was linked into the CLAP artifact together with the
shared rlib and exported by default; measured: `dumpbin /EXPORTS dist/HiFiShifter.clap` returned 4
symbols (besides `clap_entry` also `GetPluginFactory` / `InitDll` / `ExitDll`). They mean nothing in
CLAP; if they reappear, someone pushed a format shell back into the shared layer
(`hifishifter-plugin`).

The check covers all module entries of VST3 on three platforms: `InitDll`/`ExitDll` on Windows,
`ModuleEntry`/`ModuleExit` on Linux, `bundleEntry`/`bundleExit` on macOS, plus `GetPluginFactory`
shared by all three; each must be absent, not just one.

## `the_clap_module_links_the_real_fcpe_estimator`

This was the actual cause of that bug report: `default-features = false` once turned the kernel's
`onnx` off as well, so `fcpe_onnx` compiled to a stub (`is_available() = false`, inference always
failing). The "pitch analysis" after capture then produced only DYN levels (the illusion of
`has_data = true`) and F0 stayed empty: `pitch_orig` was assembled as all zeros and `pitch_orig_key`
never set, so the original line did not appear, the render gate timed out after 60 s pending, and only
after the user drew the parameter line was a pass-through with `f0=0` triggered. The three symptoms
share one origin. VST3/App always carried onnx and only the CLAP path was broken, so the gate is pinned
at the CLAP layer.

Criterion without touching the model: with empty input the stub returns
`Err("ONNX feature not compiled")`, while the real implementation returns `Ok(vec![])` right at
`mono.is_empty()`. No session is loaded, no file is read, no GPU is needed.
