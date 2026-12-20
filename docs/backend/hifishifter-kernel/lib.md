# lib.rs

Source: `backend/hifishifter-kernel/src/lib.rs`

HiFiShifter's offline audio kernel. It holds the part that depends on neither Tauri nor an
audio device: the timeline model, mixdown, stretching, render caches, vocoder, pitch analysis
and editing. The ARA plugin side (`hifishifter-plugin`) depends only on this layer, so the
plugin does not bring the WebView2 / Tauri runtime into the DAW process.

## How the boundary was set

Not by guessing a dependency closure but by measuring: take the `crate::` reference closure
starting from `mixdown`, strip references inside `#[cfg(test)]`, exclude the device layer
`audio_engine`, and the result is 41 modules whose production code contains not a single
`tauri::`.

Two changes (both made in the app layer, see their commit messages) established the edge:

- `host`: when a kernel worker must trigger background rendering on the host side it goes
  through a callback instead of reaching into `commands::playback`.
- `events::events`: UI events go through a process-wide exit, so call sites no longer hold a
  `tauri::AppHandle`.

What stays on the app side: `commands` (IPC wrappers), the device half of `audio_engine` (the
cpal stream in `engine.rs`, `snapshot.rs`), host features such as clipboard / search /
recording, and `tauri` itself.

## Relationship to the app

The kernel is a dependency of the app. The app-side `backend/src-tauri/src/lib.rs` re-attaches
these modules to its crate root with `pub use`, so existing paths such as
`crate::mixdown::...` inside the app stay completely unchanged.

## Clippy policy

CI once used `RUSTFLAGS: "-Awarnings"`, which silenced the warnings of the whole workspace, so
190 clippy warnings (some of them dead code and always-true assertions) stayed invisible for a
long time. That was removed. Instead, the style lints that are accepted consciously are listed
one by one in the `#![allow(...)]` at the top of the file, so defect lints keep their default
level and are not drowned by noise. Each entry is a judgment, not a shortcut:

- `too_many_arguments`: many audio/DSP functions naturally take a group of related parameters
  (buffer, length, sample rate, gain, ...); forcing a struct only turns call sites into literals.
- `neg_cmp_op_on_partial_ord`: `!(x > 0.0)` is deliberate NaN semantics. A NaN comparison is
  false, the negation is true, which is exactly "invalid values count as inactive";
  `partial_cmp` would turn one plain expression into a three-arm match.
- `doc_lazy_continuation`: continuation indent in docs is pure layout.
- `manual_checked_ops`: `if d != 0 { a / d }` equals `a.checked_div(d)`, and the former
  matches the surrounding explicit bounds checks in numeric code.
- `len_without_is_empty`: these cache structures have no `is_empty` semantics; adding one
  would only satisfy the lint.

## `debug_eprintln!` (and the log macros)

The macros were originally defined at the app crate root while the call sites are all over the
kernel modules (renderer, pitch analysis, caches). Macros are text-scoped, so once modules
moved the macro had to move with them, or, like `crate::log_limiter`, the implementation had to
live in the kernel. Both were done: the macro is redefined here and the rate-limit
implementation moved into the kernel.

## Native vocoder `vslib` gate

`target_arch` is required because `#[link(name = "vslib_x64")]` in `vslib.rs` is a link-time
directive: whenever the module takes part in compilation the linker must find that import
library on the search path. `build.rs` adds `third_party/vslib` to the search path only on
x86_64 Windows (the `.lib` is x64 machine code and cannot link into ARM64). Without
`target_arch`, Windows ARM64 compiles all the way and fails at the final link with
`LNK1181: cannot open input file 'vslib_x64.lib'`; run 46016687058 of
`Build Backend (windows-arm64)` went red exactly this way (before that it never got past
CMake, so the inconsistency had not shown up).

The gate line must match `pub mod vslib_processor;` in `renderer/mod.rs` and
`pub(crate) use hifishifter_kernel::vslib;` in the app-side `lib.rs` verbatim. If any of the
three loses a `target_arch`, the same link failure appears, so
`scripts/checks/check-vslib-arch-gate.py` checks them one by one.

## GPU diagnostic counter

The process-wide "diagnostics running → mute the realtime path" counter is not Windows-only:
the writers are the kernel's warm-up / benchmarks and the readers are the app's audio callback
and the plugin's realtime output stage, and both exist on all three platforms. It used to be
blocked by `cfg(windows)`, so these call sites failed to compile on Linux/macOS (exposed as
soon as the ONNX path was turned on).

## `alloc_probe` (test allocation metering)

The `streaming_pitch` acceptance that "peak working set is independent of media length" can
only be verified by really measuring allocations; comparing output curves or frame counts does
not cover it at all. `#[global_allocator]` takes effect per crate, so the kernel's test binary
needs its own copy and cannot borrow the app's; both implementations are identical. The
allocator is replaced only in test builds; release binaries use the system allocator with no
runtime cost.
