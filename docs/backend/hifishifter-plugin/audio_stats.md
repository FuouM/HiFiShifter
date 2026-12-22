# audio_stats.rs

Source: `backend/hifishifter-plugin/src/audio_stats.rs`

Cross-format readings of the audio callback: panic count, slow-block metering and the
output-fully-written audit switch.

## Why these must be shared

They used to live entirely in `vst3.rs`: the counters were private statics of VST3, the switch a private
function of VST3, and the diagnostic bundle (`editor/gui/client.rs`) read
`crate::vst3::audio_panic_count()` directly. So in a CLAP session these three items were always 0, not
because no panic happened on CLAP but because on CLAP nobody was counting. The diagnostic bundle looked the
same under both formats while meaning different things, which is worse than missing one reading.

## Why not a field of `ExtensionOwner`

Slow blocks and panics are process-level facts: they describe the behaviour of this module on the host
audio thread and are independent of "which instance, which document". Putting them in the owner would make
each instance keep its own copy while the diagnostic bundle could read only one. The caller of
`audio_panic_count()` (the bootstrap payload in `client.rs`) has no owner context either.

## Audio thread discipline

Only atomic reads/writes and one `OnceLock` read; no allocation, no locks, no file writes. Formatting and
persisting are done by non-realtime threads (see `ExtensionOwner::log_buffer_audit` and the diagnostic
bundle).

## `AUDIO_SLOW_BLOCK`

Why 50 ms: `process` runs hundreds of times per second so every call cannot be logged; but once it blocks,
the host waits for the audio thread when closing a window or resizing, and the whole UI freezes with
nothing in the log. 50 ms (about two blocks of 1024 frames at 44.1 kHz) separates "the host is waiting for
the audio thread" from normal jitter.

## `note_panic`

A count and not a log: the audio thread must not write files or take the log lock (see
`realtime_callbacks_do_not_enter_the_file_logger`), yet the panic scene must leave a trace. Count once and
let the next UI poll or diagnostic bundle persist it.

## Rejection counters

A count and not a log: in a wrong state the host calls process repeatedly block by block, and one
`log::error!` per block would take the file-log lock on the audio thread. The equivalent VST3 path also has
zero logs and writes atomics only, so both formats share the process-level readings here.

## `buffer_audit_enabled`

Why both formats share one switch: the subject of the audit is whether the output planes were fully
written, and the planes are written by the shared `render_block`; the shells differ but the branches that
miss writes are the same set. The audio thread only reads atomics and the switch itself is read once during
warm-up.

Why tests need an override: the "high" tier is driven by user configuration and process-wide configuration
is neither easy nor right to change in parallel tests: one test turning the audit on would light up every
other test in the process. The thread-local affects only the current test thread and resets on Drop.

## `test_support`

Why `test-support` and not `#[cfg(test)]`: tests of the format shells (`hifishifter-vst3`) also need to
turn the audit on, and the `test-support` feature is enabled only in test builds (criterion in
`format_feature_boundary`).
