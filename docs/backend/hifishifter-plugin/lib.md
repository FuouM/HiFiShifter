# lib.rs

Source: `backend/hifishifter-plugin/src/lib.rs`

The **format-independent implementation layer** of the HiFiShifter plugin.

## What this crate is

It is the one implementation that the VST3 shell (`hifishifter-vst3`) and the CLAP shell
(`hifishifter-clap`) both link: the ARA document model, render scheduling, the editor view
stack, capture commands, host adaptation and diagnostic logging. A shell only does the ABI
translation of its own format (host-provided time and buffers are converted once at the
boundary); the semantics exist only here. This crate is an **rlib** and produces no binary a
host can load; the module entry points (`GetPluginFactory` / `clap_entry`) live in the
respective shell crates.

## Two ways to load, one code base

When the host supports ARA, the plugin sits in the DAW as ARA2 and the timeline content follows
the DAW. When the host does **not** support ARA it is still an ordinary insert effect that
works mainly through the capture path, so neither this crate nor its logs/diagnostics should
equate "plugin" with "ARA plugin".

Goal (design document section 5.1): **reuse the offline kernel that already exists in the main
program** instead of writing a second renderer.

Boundary: no device I/O, no dependency on Tauri IPC or the app runtime. The embedded editor is
a native WebView2 view stack and does not take over the host message loop; A5-v2 forbids
Tauri/wry/app/cpal, pinned by the dependency-tree guard.

## Structure

- `vst3_abi`: the VST3 ABI **vocabulary** (types / result codes / TUID layout / `FUnknown`
  prefix). It is the only place where the VST3 ABI may appear in the shared layer; the reason
  is in its module docs.
- `runtime`: process-level ARA factory and companion association.
- `ara`: accumulation of host model callbacks (`model`) and the mapping `ARA -> TimelineState`
  (`mapping`).
- `render`: a thin wrapper that hands a `TimelineState` to the kernel for offline rendering.
- `editor`: the embedded editor (shared view stack + command dispatch).
- `host`: host backend selection and the REAPER native extension.

## Why there is no VST3 factory here

The VST3 module ABI (entry symbols, factory, component, processor, `IPlugView`,
`IConnectionPoint`) lives entirely in the `hifishifter-vst3` shell crate. It used to stay in
this crate only because "VST3 was implemented first"; the consequence was that every other
shell's artifact linked and exported the VST3 entry symbols (measured 2026-11-17:
`HiFiShifter.clap` exported 4 such symbols), which is why the shells were split.

## Clippy policy

CI's clippy step fails on warnings for the **whole workspace** (`-D warnings`), and this crate
had never been linted: its `build.rs` needs the ARA/VST3 SDKs, which the other workspace
crates do not, so its warnings went unseen for a long time. Everything fixable was fixed in
the source; what remains are **consciously accepted style lints**, listed one by one in
`lib.rs`, so defect-class lints stay at their default warning level. Each is a judgement, not
a shortcut.

### `clippy::vec_box`

Playback snapshots are allocated one `Box` each: `AtomicPtr<PlaybackSnapshot>` points straight
at the boxed object, and a `Vec<PlaybackSnapshot>` would move elements on growth and
invalidate published raw pointers. The same holds for `Vec<Box<u8>>` in test fixtures: that is
a placeholder for an "opaque host handle", not a container.

### `clippy::items_after_test_module`

Test modules sit next to the code under test with production code after them. Reordering would
be a pure move diff (`render/extension.rs` alone is 1700 lines) with no semantic gain.

### `clippy::while_immutable_condition`

Test wait loops use `while <invariant>` to express "poll until satisfied"; the timeout is
handled by a deadline assertion in the loop body. Rewriting as `loop` would hide the stop
condition deeper.

### `private_interfaces`

This crate is the rlib shared by both format shells (VST3 / CLAP): `ExtensionOwner` /
`DocumentSession` must be `pub` so the shells can forward ARA binding to the **same**
implementation, while their public method signatures expose internal collaborator types of
this crate (snapshot publisher, region key, ...). Those types are not part of the external
contract and must not be promoted to `pub` just to silence a lint, which would turn
implementation details into an API others can depend on. The real boundary is constrained by
the fact that the shells call only a few methods.

## `decode_component_state_json` (state bytes helper)

Test only: strips the host-visible component state byte block down to the `EditState` JSON.
Why it is exported from the crate root: the tests of `hifishifter-vst3` / `hifishifter-clap`
must assert "what exactly did the host store", and what they see are the **wrapped** bytes
(container + optional compression); the two unwrapping layers exist in only one
implementation, here.

## `test_support`

The **only** external exit of the shared test fixtures (the `test-support` feature; absent
from product builds). Why it exists: black-box tests of a format shell (`hifishifter-vst3`)
must drive the shared render/edit surface, and `#[cfg(test)]` modules of an rlib dependency
are invisible to consumers. A shell enables `test-support` in its own `[dev-dependencies]`;
the product-build criterion is pinned by `format_feature_boundary` (the feature must not
appear in the tree).

Why `region_owners` is not made public: the registry type and its error type are
implementation details; shell tests only need the single action "register one".

## Async warm-up in test binaries

Why the test binary turns off the async warm-up before `main`: see the comment of
`settings_store::apply_to_process`. libtest's exit has no cleanup hook; when the warm-up
thread is torn down in the middle of "building an ONNX session", the whole test binary exits
with `0xC0000005` (Windows) / SIGSEGV (Linux), even though every case passed. The copy in
`settings_store` only covers cases that went through the settings push path; this one runs
through `ctor` at CRT initialisation and covers **all** chunks.

## `VERSION`

Why it is not `CARGO_PKG_VERSION`: the **single source** of the product version is
`src-tauri/tauri.conf.json`, injected by `build.rs` as `HFS_PRODUCT_VERSION`. Reading this
crate's `CARGO_PKG_VERSION` would introduce a **second copy**: changing only one place makes
the plugin and the standalone app's About dialog report different versions (this has really
happened once). `tests/version_parity.rs` pins the other copies (Cargo.toml / package.json,
...) to this one value.

## Form label (About dialog and diagnostics bundle)

Why "ARA plugin" cannot be hard-coded: when the host does not provide ARA, the plugin is still
usable as an ordinary VST3 (mainly through the capture path). Hard-coding ARA makes users
report with a screenshot that does not match the real running form, while the first thing a
developer must judge is "which path did this log come from".

Why the criterion is "has a capture store and is not bound to ARA": the capture store only
means something on instances where the host did not go through ARA; once ARA is bound the
geometry comes from the host and the capture path does not apply.

Why the label is chosen by tag: the same shared code runs in several shells, and hard-coding
"VST3" would make the About dialog and diagnostics bundle of other sessions call themselves
VST3, so the very first sentence of a user's screenshot report would be wrong. Why every tag
is matched explicitly: a `(_, _)` fallback would silently label a future format (au, ...) as
VST3; a new tag makes the compiler force an explicit decision here.

## `set_log_tag` / plugin type tag

The **plugin type tag** of this cdylib (`vst3` / `clap` / a future `au` ...).

Why it is the single registration point of the format identity: `hifishifter-plugin` is the
shared layer for all shells, and the same fact appears in three places: the log line prefix
(`log_line`), the form label of About / diagnostics bundle, and the **log file name and
session header** (`diagnostics`). Three places guessing the format separately will inevitably
diverge: a CLAP session once showed `[vst3] ARA factory built` because only the log prefix was
changed and the logging system's idea of "who am I" was not. Now this single `set_log_tag`
registers it and everything else is derived.

When adding a plugin format, call `set_log_tag("<tag>")` once from its cdylib entry; file name,
session header, rotation and diagnostics bundle follow automatically without touching the
shared layer or the naming module.

Registering: a duplicate registration is ignored (the first wins, matching the one-shot
semantics of module initialisation). Why each cdylib must register from its earliest entry:
the shared layer may need to log before any component is created; registering later would put
the first few lines under the default file name.

## `log_tag`

Current plugin type tag; VST3 when none was registered (the historical default and this
crate's first and only shell originally). Why it is public: `diagnostics` uses it to build the
log file name and session header; a shell can also read it back for self-checks.

## Session header product label

The product identification in the session header: when logs are put together, the plugin
format must be distinguishable at a glance. It is derived from the format tag, so a new format
needs no change here.

## `resolve_host_identity`

Resolves and records the host identity (process evidence chain; both formats share one
criterion).

Why CLAP must call it too: the evidence for identity resolution (process image, ancestor chain,
environment variables) is format-independent, and the host segment of the log file name
`plugin-<format>-<host>.log` is decided by it; not calling it would mean every CLAP bug report
only has `plugin-clap-unknown.log`.

## One-shot user directory layout migration

A one-shot layout migration of the user-level directory (**once per host process**).

Why the plugin runs it: users may install only the plugin and never open the standalone app
(common among REAPER users). Then the migration can only be triggered by the plugin; otherwise
their settings and PCM staging would stay under the `com.arounder.hifishifter\` level forever.

## `init_process_state` (process-level initialisation)

Product version plus user directory layout migration (**shared by both formats**).

Why it is a separate function: the CLAP shell has no bundle-style resource directory, but it
needs this whole section just as well, since users may install only the plugin. CLAP's
`entry_init` used to register an **empty hook**, so CLAP-only users' data stayed in the old
layout forever; worse, `set_layout_migration_hook` is a process-level `OnceLock`: whoever
registers first wins, and a CLAP load first would block VST3's real one. Now both shells
register the same function pointer, so the order does not matter.

Why it must run before `diagnostics::init()`: log initialisation creates `<local root>\logs`
and writes files immediately; the migration criterion is "never merge when both old and new
roots exist", so once the log directory is created first, old logs can no longer be moved.

Why the migration runs after the hook: log initialisation creates the `logs` directory first
and the migration criterion is "do not merge when both roots exist"; the hook must be
registered first, otherwise every entry would repeat this ordering.

Lock readings telling the truth: see `plugin_core::sync::set_lock_thread_role`. The core library
cannot see "is this thread a host thread", and that verdict was an unconditional suffix, so a
background thread queueing for a lock would also be written as "holding the lock while calling
the host". The role marker lives in this crate's `host::thread_mark`, and this is where it is
handed over.

## `register_models` (model and vocoder resources)

Registers this module's inference model and vocoder resources (**shared by both formats**).

Why it is public: VST3 calls it in the module entry; CLAP's module entry did not have this
step, so models were registered only when the editor was first opened and a session was built,
and a session that "renders/exports without ever opening a window" would hit
`models unavailable` first. Registration is idempotent, so calling it early has no side
effect.

## `log_line`

Writes one diagnostic line.

Why not `println!`: the plugin runs inside the host process and stdout usually goes nowhere.
`log` goes to the log backend the host has assembled; when the host has none it silently
drops, so a "log cannot be written" never affects music making.

Why it is `pub`: the diagnostic lines of the format shells also go through here: the
`[<tag>]` prefix comes from `log_tag`, the single registration point of the format identity. A
shell with its own copy would bypass the registration, which was exactly the root cause of
`[vst3] ARA factory built` appearing in a CLAP log.

## `ara_callback_guard`

Enters an ARA/VST3 callback called directly by the host and counts its time into the
`[ara] callback total` ledger.

Why shells can use it too: `AraCallbackGuard` lives in `pub(crate) mod host`, which format
shells cannot name; returning `impl Drop` hands out only "the guard" and does not expose the
internal type.

## `gui_log` (GUI lifecycle diagnostic lines)

Session boundary, mid tier (Info).

Why it is graded by meaning: it used to be raised to WARN only so that it would be visible,
and then every launch mixed a few false faults into the "low" tier. Now the user-chosen
verbosity controls visibility: switch to "mid" when troubleshooting, and the "low" tier of a
normal session keeps only real fault signals.

## `log_module_loaded`

The "I was loaded" diagnostic line at the module entry (**shared by both formats**).

It answers "did the host merely scan me" or "is the host really using me": when a user reports
"the plugin disappeared", the first thing to confirm is whether the module was loaded, which
version and which target platform. The CLAP shell used to have no module-level record at all,
so the same diagnosis could only be half-answered from the two formats' logs.

## `catch_ffi` (panic containment for FFI entries)

Since Rust 1.71 a panic crossing an `extern "system"` boundary aborts, and the host (DAW)
process crashes with it. **Every entry called by the host** must contain its own panic into an
explicit failure value; this is not a special case of the audio callback but a rule for the
whole ABI surface.

Why the fallback is given by the caller: the "honest failure value" differs per entry (QI
should return `K_NO_INTERFACE`, refcount should return the count, view creation should return
null), and the primitive must not guess for the caller. The contained panic is logged uniformly
(with the payload text), so diagnostics have something to go on.

## `shutdown_module` (the only module unload implementation)

Both formats' module entries call it.

Why unloading cannot only tear down windows: at the cleanup point before the host's last
release of the module there are three kinds of things to collect:

- the editor (window classes, WebView2 callbacks, private GTK thread): `editor::shutdown`;
- slow-lane tasks (measured in minutes): they hold this module's code pages, and after unload
  the next execution would be a wild jump;
- the log buffer (lines accumulated during the grace period): flushed by the caller after
  this function returns.

Before, only VST3's `ExitDll` did the first two, and CLAP's `entry_deinit` only tore down the
editor: the same host action (unloading the module) left different residue in the two formats,
and the shape of the residue is exactly "crash after unload", which is the hardest to
attribute.

Why the return value is "has the editor been fully closed": it is the historical return value
of VST3 `ExitDll`; CLAP does not need it, but the two formats must give the same conclusion
(diagnostic lines also use it to judge whether a normal unload is possible).

Why the wait is time-limited: slow-lane tasks are measured in minutes, so give up when the
wait is not satisfied. The module is already pinned by `editor::pin_module` (when a slow-lane
task starts / the editor attaches), so the host's later `FreeLibrary` does not really unload;
the wait only gives the "normal case" (no background work) a clean wrap-up.
