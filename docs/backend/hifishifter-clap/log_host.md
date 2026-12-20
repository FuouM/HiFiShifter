# log_host.rs

Source: `backend/hifishifter-clap/src/log_host.rs`

The host log backend of CLAP (`clap.log`) as a thin adaptation layer onto the shared logging system.

## What lives here

Only two things: the ABI declaration of `clap_host_log_t`, and registering the host callback as a
forwarding sink of the shared diagnostics. The file log (directory, format, session header, rotation,
level, panic hook) is **entirely** the job of `hifishifter_plugin::diagnostics`. This module used to
install its own `log::Log`, open its own file and hard-code the Info level, so one CLAP process had
two logging systems at once: an un-timestamped, non-rotating `plugin-clap.log` and an empty VST3
session opened by mistake through host identity resolution. Once logging has two implementations they
inevitably diverge.

## Why the extension is queried only after init

`clap/plugin.h` states "It is forbidden to call it before plugin->init()". So `install` is called from
`plugin_init`, not from `clap_entry.init` or `create_plugin`.

## `clap_host_log_t`

Why it is public: `tests/clap_layout.rs` compares the layout field by field with the native header
using the same type.

## `HOST_PTR`

The currently registered `clap_host_t` (the first argument passed to the log callback).

Why global but registered once: `log::set_logger` cannot be undone within a process and the shared
logging system is installed once as well; only the first host instance that provides `clap.log` is
used, and later instances reuse the same pointer. Why only the first is registered: letting a second
instance overwrite the pointer would reroute the first instance's diagnostics out of nowhere, and the
host unload order is unpredictable.

## `forward_to_host`

Hands one formatted line to the host's `clap.log`.

Why a function pointer: `diagnostics::set_host_sink` takes a format-independent `fn`; the severity
mapping happens once here, so CLAP's severity constants do not leak into the shared layer. The host
callback may keep the message past the return, so a NUL-terminated C string is handed over; when
`CString::new` fails (an interior NUL in the message) it degrades to a fixed text and never panics.

## `install`

Called by `plugin_init`: queries the host's `clap.log` and registers the forwarding sink.

Why no logger is installed any more: the shared `diagnostics::init()` was already installed at
`clap_entry.init`; only an optional host backend is added here. Without `clap.log` in the host the
file log works as usual.

## `clear`

Removes the host pointer at `clap_entry.deinit`; forwarding becomes a no-op afterwards and the file
log is unaffected.

Known boundary: `log::set_logger` cannot be undone in a process, so within one module load the host
log only recognises the first host that provides `clap.log`. If the host destroys that instance before
`deinit`, later forwarding is dropped instead of crashing. This is a process-level singleton
constraint of the `log` crate, not a capability declaration.
