# lib.rs

Source: `backend/hifishifter-vst3/src/lib.rs`

The VST3 plugin shell of HiFiShifter.

## Boundary

This crate knows only the VST3 3.8 module ABI (entry symbols, factory, component/processor, edit
controller, connection point, `IPlugView`) and the ARA <-> VST3 COM entry. Time, buffer, state and
resource rules always go through `hifishifter-plugin` (the format-independent implementation
layer) and `hifishifter-plugin-core`. Render scheduling, snapshot output and the editor lifecycle
all land in the shared layer; this crate only translates the ABI. The ABI vocabulary (`TResult`,
TUID layout, the `FUnknown` prefix) comes from `hifishifter_plugin::vst3_abi` in the shared layer;
shared code such as the REAPER native extension consumes it as well.

Capability boundary: when the host supports ARA, the plugin attaches to the DAW as ARA2; when it
does not, it is still a normal VST3 (capture path). The VST3 SDK C++ runtime is not linked (the
ABI surface is handwritten, see the `vst3` module docs), and there is no Tauri/wry/app runtime.

## Why this crate is a separate shell

The shell used to live in the shared layer (`hifishifter-plugin`). As a result, artifacts of the
other shells were linked and exported VST3 entry symbols, and CLAP builds were forced to check out
the VST3 SDK. That is why the shells were split.

## Clippy policy

CI runs clippy on the whole workspace with `-D warnings`. The shell was moved over from the shared
layer as a whole (see the file headers of `vst3.rs`, `view.rs` and `connection.rs`) and keeps the
exemptions the original crate had for the same code; each one is a judgement, not a shortcut:

- `clippy::vec_box`: test fixtures allocate playback snapshots one `Box` each (`Vec<Box<u8>>`
  stands in for an opaque host handle).
- `clippy::items_after_test_module`: the test module sits next to the code under test and
  production code follows; reordering would only be a pure-move diff with no semantic gain.
- `clippy::while_immutable_condition`: test wait loops use `while <invariant>` to express "poll
  until satisfied", the timeout is the deadline assertion in the loop body; rewriting as `loop`
  would bury the stop condition deeper.

## `VERSION`

Product version for display. Why not `CARGO_PKG_VERSION`: the single source of the product
version is `src-tauri/tauri.conf.json`, injected by `build.rs` as `HFS_PRODUCT_VERSION`.
`tests/version_parity.rs` pins every copy to this one value.

## `test_prewarm_guard`

Why the test binary must disable async prewarm before `main`: libtest has no exit hook. When the
prewarm thread is torn down in the middle of "build ONNX session", the whole test binary exits
with an access-violation status (Windows) / SIGSEGV (Linux), even though every case passed.
The tests of `hifishifter-plugin` and `hifishifter-clap` have the same safeguard.

## `register_bundle_layout_and_initialize`

Resource root registration for the VST3 bundle layout plus process-level initialization.

Why the resource layout is here and not in the shared layer: a VST3 module is a bundle
(`Contents/Resources`), and the only implementation of the resource root, `resource_root`, needs
to know where this module is and which layout it has. CLAP registers the Sibling layout in its own
`entry_init`: this is a contract difference between the two shells (bundle vs single file), not
implementation drift.

Order, identical to `entry_init` of `hifishifter-clap`: resource root -> process state
(migration) -> logging -> models -> ARA runtime. Only two differences: this shell registers
`BundleContents`; and the ARA runtime must be built before the factory can be queried (CLAP may
build it lazily through `companion_for`, but builds it at entry too, for symmetry).

Resource layout before process state: `initialize_process_state` only registers migration hooks
and runs the one-time migration; the resource root must be in place before anything reads
resources next to this module.

Why the format tag is registered explicitly: the format tag is the only source of the log file
name and the session header. VST3 is the historical default of the shared layer, but explicit
registration makes "both formats run the same logic" visible at the entry and keeps a future
default change from silently breaking it.

Why one log line is written: host scans reach this point too. With the line, the log can tell
"the host only scanned me" from "the host really uses me"; after the former no other line is
normal.

Why the ARA runtime is built at module entry: a factory query may come before any component is
created; building the ARA factory first gives the VST3 side something to return when it later
queries `IPlugInEntryPoint`.

## `module_initialize`

Module-level initialization: the entries of the three platforms do the same thing, so there is a
single implementation.

Why it returns `true` even on failure: let the host list the classes and put the reason in the
log. Returning `false` makes the host skip the plugin, and then nothing can be learned. This
trade-off was measured in the probe phase. Exception: panic. `guard_ffi` has already logged the
panic text, the module state is unknown, and it is better to have the host skip the plugin than to
insert it into N tracks with a broken runtime.

## `module_shutdown`

Module-level teardown, the cleanup point before the host's last release of the module. Same order
as `entry_deinit` of `hifishifter-clap`: the shared layer's `shutdown_module` (editor + slow lane)
first, then the logs still held in the buffer are flushed to disk.

## `GetPluginFactory`

VST3 module entry: returns `IPluginFactory*`. Why `runtime()` first: a factory query may come
before any component is created, so the ARA factory is built first, which gives the VST3 side
something to return when it later queries `IPlugInEntryPoint`.

Why the IID layout is written to the log: it is a precondition for "the plugin can talk to the
host" and is otherwise invisible. A wrong layout fails as the host returning a null pointer, with
only one `available=false` line in the log. Pinning it near the session header lets the first
glance rule out a whole class of guesses.

## `DllMain` (DLL_PROCESS_ATTACH)

Thread DPI promotion for the VEGAS family wrapper layer.

Why `DllMain` and not `InitDll`: `InitDll` is the VST3 convention entry and REAPER calls it
explicitly, but the sfvstwrap of the ACID/VEGAS family only calls `LoadLibrary` and does not
promise to call it. The promotion matters only if it happens before the wrapper window is created,
so the earlier the entry the better, and `DllMain` is the earliest point we can get.

Loader lock discipline: only unsynchronized kernel32 operations are allowed here (see
`host_identity::promote_wrapper_thread_dpi`): image name query plus thread context read/write; no
COM, no threads, no file I/O. The result is logged later, at the `editor DPI facts` line of the
attach point.

`DLL_PROCESS_ATTACH` (winbase.h) only: `DLL_THREAD_ATTACH` is left alone because the promotion
only makes sense for the one case where the loading thread will later create the wrapper window;
`DETACH` is left alone too (unload cleanup is the job of `ExitDll`, and nothing with side effects
is done under the loader lock). The function returns `TRUE`: never block loading.

## Unix module entries

Why they are needed: the VST3 module ABI is not just "has `GetPluginFactory`". Windows uses
`InitDll`/`ExitDll`, Linux uses `ModuleEntry`/`ModuleExit`, macOS uses `bundleEntry`/`bundleExit`
(and needs `Contents/Info.plist` first, since the host finds the module binary through CFBundle).
When the host cannot find an entry symbol it does not report an error; the symptom is "this plugin
has 0 classes", exactly the same as a misspelled symbol, so all three sets of entries are exported
explicitly instead of betting on the host's tolerance.

Why the macOS parameter is `*mut c_void`: `CFBundleRef` in the signature is just a pointer; this
module does not read it (no CFBundle metadata query), so a raw pointer is enough and avoids a link
dependency on CoreFoundation.

Why the guard is at the entry and not only in the function it calls: a panic crossing an extern
boundary is an abort; putting the guard on the boundary does not depend on "every callee remembers
to wrap".
