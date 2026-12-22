# logging.rs

Source: `backend/src-tauri/src/logging.rs`

Global logging infrastructure of the app.

## Design

- The `log` crate is the only facade; application code uses `log::info!` / `log::warn!` /
  `log::error!` / `log::debug!` (hot paths still use `debug_eprintln!`, trimmed at compile
  time).
- `StderrLogger` writes level-tagged lines; a tee thread then reads stderr, adds a
  timestamp, writes the log file and echoes to the real console. Output that third-party
  libraries (ORT, vslib, cpal, ...) write straight to stderr is captured as well.
- By default the log goes to the platform log directory; `--log-file=<path>` picks a path
  and `--log-file=-` disables it explicitly.
- The panic hook writes panic details (with backtrace) to the log, so users can still
  submit a log with context under `panic = "abort"`.

Directory, line format, session header and rotation are **not** implemented here. They
live in `hifishifter_kernel::logfile`: the ARA plugin must produce logs of the same shape,
and two copies would drift (the plugin copy previously had no date, no version and no
rotation). This module keeps only the app-specific part: the **stderr pipe + tee thread**,
which also captures third-party output written straight to stderr (the plugin runs inside
the host process and has no such need).

## `LOG_FILE_NAME`

The app log file name differs from the plugin's `plugin.log` on purpose: both shapes now
log into the same directory, and different names keep them from overwriting each other and
let rotation work per file name.

## Non-blocking log queue

Problem: the old `StderrLogger::log` wrote straight to stderr, which is a pipe of fixed
capacity (`PIPE_BUFFER_BYTES`). Once the pipe is full `write` blocks the caller, so "the
log system is stuck" meant "every thread that ever logged is stuck", including the main
thread; the window stops pumping and Windows declares Application Hang. Diagnostics
killing the product is the worst failure mode of this layer.

Approach: this process's own log lines go only to an in-memory queue (never blocking) and
the `log-writer` thread moves them to the file. When the queue is full the **oldest** line
is dropped: the lines right before the stall are the evidence, dropping new ones drops the
answer.

## `write_pending`

Order matters, confirm the writer first and take the queue second. In the opposite order,
when the writer is not ready the batch has already left the queue and can only be dropped;
that is how the first lines of startup (before the tee opened the file) were lost, and
those are the lines most often wanted.

Lock order: writer, then queue. `push_line` takes only the queue lock and never the writer
lock, so there is no cycle.

A failed write of a single line must not end the drain thread: the file may be only
briefly unwritable, and after exit the queue would grow to its cap and start dropping
lines, which is far worse than losing one line.

## `try_flush_logs`

A hang dump must be written even when the log system itself may be the culprit.
`flush_logs` blocks on the writer mutex, which is the last thing to do in that situation;
the best-effort flush gives up immediately when the writer is held.

## `queue_stats`

Why the hang dump copies it: if the queue is at its cap and the drop counter keeps growing
at hang time, "the log system cannot keep up" is part of the evidence, and this reading is
the only way to tell it apart from a business-code deadlock.

## `flush_logs`

The only place on the log path that can still block (diagnostic export, panic and exit
each call it once). A beacon is set so a hang dump can tell "stuck in business code" from
"stuck flushing the log". The in-memory queue is moved into the writer before flushing,
otherwise the last lines before a panic/exit would stay in the queue.

## `init_logging`

Why `load_initial` comes first: the level is fixed in `main.rs:40`, before Tauri setup and
before the frontend `get_ui_settings` happen, so the policy file must be read before the
logger is installed.

Why the "off" tier does not `dup2`: `dup2` is process-wide and irreversible; once
redirected, third-party stderr is owned by the pipe. Off must produce **strictly zero
output**, so nothing is taken over, no directory is created and no thread is started.

Why idempotence must live in this function: the desktop has two call sites. `main.rs`
calls it directly, while `run()` calls `platform::logging::init()`, whose `Once` is never
consumed on the desktop path (`main.rs` bypasses it). Logging was therefore initialised
twice: two tee threads, two 1 MiB pipes chained end to end (tee2 writes the "console echo"
into tee1's pipe), every line written to disk twice (half of them with two timestamps).
5 416 lines of a field log looked like that, and it doubled the blocking risk of the log
path. Idempotence belongs on the one real entry point.

The drain thread must already run **before** the tee opens the file: all logs before the
tee is ready (including the "starting" line) first land in the queue, and `write_pending`
returns false and retries until the writer is ready, so no line is lost.

## `default_log_dir`

Forwarded to the kernel because directory resolution is part of "logging", not an app
capability. The plugin must write into the **same directory**, so it must use the same
implementation; otherwise the two shapes log separately (the earlier situation: the plugin
had an extra `HiFiShifter` subdirectory). The environment variable `HIFISHIFTER_LOG_DIR`
overrides it, with the same name and meaning in both hosts.

## Volume self-check

The same reason as on the plugin side: the volume is only known at the moment lines are
really written. Each host keeping its own counter is correct, since they are two processes
writing two files.

## `StderrLogger::log`

Why stderr is no longer written: stderr is a pipe of fixed capacity (`PIPE_BUFFER_BYTES`)
whose full state **blocks the caller**, the main thread included. Diagnostics must not be
able to kill the product, so this process's own log lines go through the in-memory queue
(`push_line`, never blocking) drained by the `log-writer` thread. The on-disk shape is
still defined by the kernel's `format_record`, identical to the plugin.

`log::logger().flush()` means "land what I just wrote", and what was just written now sits
in the queue, so the queue is drained instead of flushing stderr.

## Throttled logging

`lib.rs` macros `log_warn_limited!` / `log_error_limited!` use it: one call site emits at
most one line per throttle window, so errors or warnings on loop / callback / per-poll paths
cannot flood the log file and eat the rotation budget. Lines suppressed inside the window
are accounted for by a `[throttled]` summary line before the call site's next emission.

The implementation moved to the kernel: kernel modules (renderer / pitch analysis / cache)
need throttled logging too, but `macro_rules!` is text-scoped and cannot move, while the
implementation is host independent (only the `log` crate and a process-wide hash table). So
the implementation lives in `hifishifter-kernel::log_limiter` and this file only forwards.
**Both sides share one throttle state**, so one call site is never windowed twice.

## `level_filter_of`

It stays here because it serves `max_level_from_env` and level decisions and has nothing
to do with the throttle implementation (which is in the kernel).

## `console_sink`

Why a tty check is needed: the echo is a blocking write to an **external consumer**. When
launched from Explorer stderr is usually invalid (writes fail at once); from a terminal it
is a console (writes are fast); from npm / CI / any launcher with pipes it is a pipe
**nobody may be reading**, and that write would stall the tee thread; then the pipe of
third-party stderr fills up and every thread that writes stderr hangs. The echo is only a
nicety and not worth that risk.

## `start_tee`

Only an unusable read end is fatal. The old implementation also treated "console handle
invalid" as failure and returned directly, but by then `dup2` had already connected fd 2
to this pipe: a 1 MiB pipe without readers blocks every thread that logs once it fills.
An unavailable console must only mean "no echo".

## `tee_loop`

Why the timestamp is added **here** rather than in the logger: the tee captures not only
the `log` facade output but also lines written straight to stderr by third-party libraries
(ORT / vslib / cpal), which have no level and no target; the only common processing is the
timestamp. Format and rotation come from the shared kernel implementation.

Why read bytes and decode leniently: `read_line` requires the whole line to be valid UTF-8
or returns `Err(InvalidData)`, yet the pipe carries more than our output (ORT / vslib /
cpal / Windows itself). **One invalid byte was enough to make the tee exit**, and with the
tee gone the 1 MiB pipe has no reader: once full, every thread that logged blocks forever.
The old code was exactly `Err(_) => break` and left no trace on exit, so the field
symptom was "the log stops cleanly, then the whole machine hangs".

Never `break` on a write failure: leaving means the pipe loses its reader and the process
hangs forever after 1 MiB. If a line cannot be written, drop it, record one unhealthy
event, and keep draining the pipe. After a runtime switch to the "off" tier nothing is
written or echoed, but the pipe must still be drained, otherwise third-party stderr
blocks the host (R2).

Only a real console is echoed (see `console_sink`): the echo is a possibly blocking
external write and the tee thread must not stop for it.

## Tests

The queue must have a cap and drop the **oldest** lines: when the writer is stuck the queue
holds the lines from before the stall, which are the evidence; dropping the newest drops
the answer. Two assertions share one test because the queue is a process-wide singleton and
tests run in parallel; two tests would clear each other's lines and fail intermittently,
which is worse than not testing.
