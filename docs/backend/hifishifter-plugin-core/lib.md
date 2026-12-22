# lib.rs

Source: `backend/hifishifter-plugin-core/src/lib.rs`

The format-agnostic contract of the HiFiShifter plugin.

## Boundary

This crate knows no plugin-format ABI type: no VST3 `ProcessContext` / `AudioBusBuffers`, no
CLAP `clap_process_t`, no AU `AudioBufferList`, and it links no companion SDK. A format shell
converts the host's time and buffers once at the boundary (into `hifishifter-plugin`'s
`BlockContext` / `AudioBlock`) and then calls into this crate.

## Why the traits are narrow

Host capabilities are optional: absence must be a first-class state and must not be faked with
0 / false. Each trait answers exactly one format-difference question, so core never depends on
a particular host protocol.

## `clippy::items_after_test_module`

The test module sits next to the code under test, and reordering would only be a pure move
diff.

## `MAIN_BUS_NAME`

The name of the main audio bus (one in, one out, shared by both formats).

Why a single constant: the host's routing UI shows the bus name to the user directly. VST3's
`BusInfo::name` and CLAP's `clap_audio_port_info_t::name` are the same thing in two ABIs.
Writing one each made the same plugin show up under two names in the two shells (VST3 once
hard-coded a single character "M", and CLAP used an empty string).

## `set_lock_thread_role`

Registers the probe that says whether the current thread is a host thread (see
[`sync::set_lock_thread_role`]).

Why it is forwarded once more in lib: the lock probe in `sync` is the crate's only `[lock]`
output, while the concept of a "host thread" belongs to the shells (the ARA model callbacks
and view timers of VST3 / CLAP). Forwarding means a shell only needs to know one entry point,
not which table the probe is installed in.

## `guard_ffi`

The panic containment primitive for FFI entry points.

Why it is in core: since Rust 1.71 a panic crossing an `extern` boundary aborts. Every host
callback of every format shell must catch it into an explicit failure value. A shared
implementation lets the static gates check the same rule crate by crate.

## `LAYOUT_MIGRATION`

The storage layout migration hook.

Why a hook rather than core depending on the kernel directly: layout migration belongs to the
application core, and core is only the contract layer. It should not pull the whole inference
kernel into the dependency graph for one one-off call. Each format cdylib injects the same
function, and it still runs only once in the host process.
