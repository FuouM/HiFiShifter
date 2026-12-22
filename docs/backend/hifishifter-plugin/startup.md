# startup.rs

Source: `backend/hifishifter-plugin/src/startup.rs`

End-to-end instance timing and slow preparation spans. No PCM or user paths.

## `StartupTrace::mark`

Why the line is logged at debug level: the startup trace is a troubleshooting readout, not an
event. In one session every instance prints it once (431 lines were seen in the field), which
buries real faults at the default verbosity.

Why it is also deduplicated per (stage, document): REAPER builds one instance per playback
region and the reference project has 52 of them, so each stage would produce 52 lines that
all answer the same question: how long did this load take to reach this stage. The first line
is the answer; the other 51 only inflate the log.

Why `emit_limited_key` is used instead of `log::debug!` plus our own bookkeeping: the
`format_args!` of `emit_limited_key` is lazy, so when the limiter swallows the line not even
the string is built, and every allocation on the host thread counts toward the 70 ms of
instance creation.
