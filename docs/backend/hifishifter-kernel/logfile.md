# logfile.rs

Source: `backend/hifishifter-kernel/src/logfile.rs`

Log file location, line format and session header, shared by the standalone app and the ARA
plugin.

## Why this module exists

"Logging" used to be written twice: the app had a directory resolver + line format + session
header + rotation in `src-tauri/src/logging.rs`, and the plugin had another set in
`hifishifter-plugin/src/diagnostics.rs`. The cost was that the two logs the user saw did not
look like the same product: the plugin's had no date, no version, no timestamps and no rotation,
while the app's had all of them. Both shapes also go into one directory (see `log_dir`), where
the difference stands out more side by side.

So directory, format, session header and rotation have exactly one implementation that both
hosts call. The directory itself is computed by `crate::app_paths` (the same principle as
`crate::config_location`: one implementation per thing).

The two hosts keep a single, real difference:

- The app uses a stderr pipe plus a tee thread, to also capture output that third-party
  libraries write straight to stderr (ORT / vslib / cpal do not use the `log` facade). It
  therefore stamps stderr lines one by one with `stamp`.
- The plugin runs inside the host process and has no stderr of its own to take over; its
  `log::Log` implementation writes the file directly with `format_record`.

The final line format produced by both is identical.

## `FLUSH_MAX_AGE`

Why a byte threshold alone is not enough: "the process is stuck" is not a log record, it is a
moment. After it no more records arrive, so the 64 KiB threshold is never filled and the last
stretch in the buffer disappears with the process. In two field `AppHangB1` cases the log tail
was one normal-looking startup line, while the minute that really hung sat in the buffer, which
is the only evidence that can answer "which lock was it stuck on".

Why 2 seconds: the order of one hang decision (`HFS_STALL_MS`, 2 s by default) plus the time
Windows takes to paint a window as "not responding". The cost is one `write` + `flush` every
2 seconds while idle, which is negligible.

## `TIMESTAMP_FORMAT`

Why the date is required: the old implementation wrote only `%H:%M:%S%.3f`, with the date only
in the session header. But logs span days, rotate and are packed into diagnostics bundles; away
from the session header's context, "14:03:22" cannot be placed on any day.

## `log_dir`

It is only a forward because directory resolution is part of logging, not a difference between
host capabilities. The plugin and the standalone app must write into the same directory, and
two implementations are bound to diverge (which is what happened: the plugin had an extra
`HiFiShifter` subdirectory). The single source of truth is `crate::app_paths::log_dir`:

| Platform | Path |
| --- | --- |
| Windows | `%LOCALAPPDATA%\HiFiShifter\logs` |
| macOS | `~/Library/Logs/HiFiShifter` |
| Linux | `$XDG_STATE_HOME/HiFiShifter/logs` (default `~/.local/state`) |

It can be overridden with the environment variable `HIFISHIFTER_LOG_DIR` (same name and meaning
in both hosts).

## `session_banner`

Why a version: when a user hands over a log afterwards, the first thing to decide is "which
version is this". The plugin log had no such line at all, so every log required asking the user
which version they installed.

## `short_session_id`

Why not a full UUID: the session header/footer must be matched at a glance in a log the user
pastes. 8 hex digits distinguish sessions within one user directory without making every line
longer. It is generated once per process.

## `log_field`

Why newlines are escaped too: logs are read and grepped per line, and a message containing `\n`
can forge entire fake log lines (log injection, CWE-117). Both hosts and the policy self-proof
line share this implementation.

## `strip_prefix`

Why it must strip: the frontend sends its own formatted line back whole and the backend writes
it again through the `log` facade, so the same line carries two timestamps, two levels and two
targets. In a field `hifishifter.log` of 13 586 lines, 1 841 lines (13.5%) looked like that, 1 448
of them under the fake target `backend_lib::commands::diagnostics`. Double prefixes are not just
ugly: counts from grepping by line no longer match what really happened, and per-target
statistics attribute frontend lines to the backend.

Why strip rather than reformat: only the prefix this code wrote itself (the shape of
`format_record`) is known for certain and may be stripped; everything else is kept verbatim.
Better to keep one extra bracket than to guess.

Splitting on ": " rather than ":" is needed because a target contains `::` (`crate::module`);
splitting on the first `:` would treat `hifishifter_kernel` as the target and leave
`::vocoder...` in the message.

## `session_banner_with_policy`

The appended `session / verbosity / source / policy / file` section answers the first
troubleshooting question: which session and which level a stretch of silence belongs to.

## `session_footer`

Why `bytes` and `lines_per_sec`: "the log was blown up by noise" used to be an invisible fact.
The user only saw logs rotating fast, but no line said how much this session had written. With
these two numbers, `lines_per_sec > 50` is a decidable alarm (see `RotatingLog::write_line`).

## `record_evidence`

Why it is needed: the main log is washed out by its own noise. Measured in the field at 116
lines/s, the 8 MiB x 3 rotation was filled in 17 minutes, so the crash scene disappeared before
the crash itself. The evidence ring is a fixed-size copy that keeps only fault signals; it is
dumped whole to `<log name>.evidence.log` on main-log rotation / panic / session footer, so the
context of the last fault survives even when the main log is washed out.

Why it does not depend on "the next log line arriving": same discipline as `FLUSH_MAX_AGE`.
Evidence cannot wait for the next event, because the next event may never come (the process is
already dead).

## `EVIDENCE_CAPACITY`

A fault's context is usually a few dozen lines (a run of warnings plus a few readings); 512
lines cover it without using memory as a buffer (4 KiB per line limit gives at most 2 MiB).

## `write_evidence`

Why rewrite the whole file each time: it is a ring copy, and incremental append would need a
cross-process offset ledger while its size is bounded by only 2 MiB. Rewriting whole keeps the
invariant "file content = ring content" always true, so readers need not think about an append
point.

## `VOLUME_WINDOW`

Why 60 s: whoever reads the log afterwards asks "how fast did the log grow in this stretch". A
shorter window makes the summary line itself noise (one per minute x every module), and a longer
one might never fire in an 84-second session, which is exactly the situation where it is needed.

## `VOLUME_MODULE_CAPACITY`

Why a bound: the module name comes from `log::Record::target()`, which normally is a
compile-time module path (a few dozen). But the type carries no `&'static str` guarantee, so
"some library uses a dynamic string as target" could make this table grow without bound, and it
sits on the path of every log line. The bound degrades the worst case to losing one line instead
of a memory leak.

Why the real table capacity is this number + 1: the `<other>` bucket takes a slot itself; once
the named modules are full, new modules can only merge into it, and that bucket may not exist
yet.

## `LogVolumeTally`

Why it is needed: "the log is eaten by one module" does not report itself. In the field an
84-second session wrote 8.3 MB, 57.3% of it from `hifishifter_kernel::pitch_clip`, and no log
line ever said so. "Too much log" could only be found by pulling the file and counting by module
by hand, while 8 MiB rotation had long washed the scene away. This line lets the log itself
answer "who writes and how fast".

Why by module rather than by level: the blame for "too noisy" almost always falls on a few
points of one module (one line per clip, one per block). Counting by level only yields "INFO is
90%", which does not help locating anything.

Why the logger feeds it itself: a caller never knows how many times its line will be written,
whether rotation will drop it or whether it is truncated; the size is known only at the moment
of the real write. So counting happens inside `log::Log::log`, not at each log point.

Why it is not unbounded: the key is `log::Record::target()`, whose type is `&'static str`, a
module path fixed at compile time. The table size is therefore determined by the number of
modules in the binary, not by runtime data.

## `RotatingLog`

Why both hosts share it: the rotation policy (limit, count, check interval, naming) is part of
logging, not a difference between host capabilities. Writing it twice must diverge; the plugin
used to have no rotation at all.

Why buffered writes: the old implementation called `file.flush()` on every line, which is a
syscall per line under high-frequency logging; measured, 40 minutes filled 3 rotated files of
8 MiB and washed away the startup scene. Now data reaches the disk when 64 KiB accumulate or on
an explicit `flush_now()`; the session header/footer, panic and diagnostics-bundle export must
force a flush.
