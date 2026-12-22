# lib.rs

Source: `backend/hifishifter-clap/src/lib.rs`

The CLAP plugin shell of HiFiShifter.

## Boundary

This crate knows only the CLAP 1.1.9 module entry and extensions. Time, buffer, state and resource
rules all go through `hifishifter-plugin-core`. Audio, capture and editing of both plugin forms
use the single implementation in `hifishifter-plugin`; this crate only translates the ABI. The
editor window is embedded through `clap.gui` and uses **the same** shared view stack as VST3
(`editor::gui` of `hifishifter-plugin`): one Policy, one set of platform primitives, one frontend
artifact. It does not link the VST3 SDK and carries no Tauri/wry/app runtime.

## Capability boundary

The descriptor declares `ara:supported` (not `ara:required`). The entry exposes the shared ARA
factory, and the instance exposes the ARA plugin extension and connects to the same document model
when the host binds; this applies only to hosts that discover ARA by the finalised ARACLAP.h
protocol. REAPER 6.71+ uses a 2022 private draft whose host implementation crashes in its own code
when real rendering is needed (see the `ara` module docs), so that ID is not answered. The CLAP
plugin in REAPER runs stably in Capture form; use the VST3 form when ARA is needed. In hosts
without ARA it is still a usable ordinary effect (Capture form).

## Test-binary preheat guard

The test binary must disable the asynchronous preheat before `main` is entered. When the preheat
thread is torn down by process exit in the middle of "building the ONNX session", the test binary
exits with an access-violation status even though every case passed (the comment of
`settings_store` in the plugin crate records the same signature). This crate's tests have no
settings-delivery path to hang it on, so a process-level guard runs at CRT initialisation through
`ctor`.
