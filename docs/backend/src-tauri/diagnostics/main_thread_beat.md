# main_thread_beat.rs

Source: `backend/src-tauri/src/diagnostics/main_thread_beat.rs`

Main-thread heartbeat and the "current synchronous command" record. When the main
thread stops responding, the module reports which command it was running, for how long,
and what the log tail looked like.

## What problem it solves

The crash of 2026-12-05 proved one thing only: the log stopped cleanly right after
`[collect_clips_needing_render]` and nothing was written for the next 23 seconds. "Who
wrote the last log line" is not "what the main thread was doing". The latter could be:

- a synchronous Tauri command (run inline on the WebView IPC thread, which is also the
  message pump);
- a lock wait (self-deadlock);
- an O(clips) synchronous walk.

The three need completely different fixes and the log said nothing about which one it
was. This module adds that sentence.

## Why `run_on_main_thread` and not a timer

The backend has no "main-thread timer", but `run_on_main_thread` posts a closure to the
event loop. If the main thread is pumping messages the closure runs; if the main thread
is occupied the closure just sits in the queue. "Posted but not executed" is therefore
a precise liveness test that needs no cooperation from the observed code.

## Why a dump file

After a permanent main-thread block the process is killed from the task manager. A
single `log::error!` line depends on the tee thread flushing in time. A separate
`hang-<timestamp>.txt` also copies the log tail, so the evidence survives even when the
log is rotated away later.

## Division of labour with the frontend watchdog

| `ui.hang.forensic` (frontend) | `[main-thread] unresponsive` (this module) | Conclusion |
|---|---|---|
| present | absent | Frontend JS is stuck, Rust main thread is healthy |
| absent | present | Rust main thread is stuck (IPC thread held by business code / deadlock) |
| present | present | Both sides wait for each other |

The 2026-12-05 incident could not tell the first two apart, which is why this module
exists.

## `HANG_GRACE`

Why 1.5 s rather than 5 s: Windows declares "not responding" at about 5 s, and the
repository rule for one synchronous slice of work is at most 8 ms. 1.5 s is two orders
of magnitude above any legitimate task and three times below the system threshold, so
anything recorded inside that window is a real event.

Why not 250 ms: system file dialogs and first-time GPU driver initialisation pause the
event loop briefly. 1.5 s keeps such normal pauses out, so the diagnostics do not lie.

## `STARTUP_GRACE`

The first 10 seconds after process start use a 6 s window, afterwards 1.5 s. Startup
builds three model sessions and performs one asynchronous ARA source read (2.0-2.3 s
observed). These are known long tasks, not hangs. The older fixed 1.5 s window wrote a
`hang-*.txt` on a normal startup, which described a normal event and made the file
useless as a "did it really hang" signal.

## `ALIVE_LOG_INTERVAL`

The worst gap of the previous investigation was being unable to tell two kinds of
silence apart:

- the Rust message pump stopped (real hang): heartbeat disappears, dump file appears;
- Rust is fine but the frontend no longer sends commands (WebView stuck): heartbeat
  continues.

Both look like "the log stopped". One `alive` line every 30 seconds separates them at a
cost of two lines per minute, far cheaper than a crash that cannot be attributed.

## `CURRENT_COMMAND`

Why `RwLock<Option<String>>` and not an atomic id: the command name arrives as `&str`.
Turning it into an integer readable from other threads needs a name table, which is
either maintained by hand (it will drift from the command list) or locked on the hot
path. Storing the name directly and allocating only when the name changes needs neither.

## Stage beacon of the message pump

`CURRENT_COMMAND` answers "which command" but not "which step of that command". The most
common step in the field is waiting for a lock, during which the command name never
changes and carries no information. The atomics record "which step am I at now", so a
dump can read "stuck in `wait.timeline` for 12.3 s".

Why only the pump thread counts: `mark_stage` is called from several commands, while
things like `handle_update_timeline` run on other threads. Filtering by the thread id
recorded at install time keeps other threads from overwriting the beacon.

## `install_pump_thread_for_tests`

`enter_command` and `mark_stage` only accept the pump thread, and the test process never
runs `install`. Without this entry both paths would be permanent no-ops in unit tests.
`OnceLock` can be written once, so only one test may use it (see the test below).

## `stage_name`

The table is hand-written on purpose: a step added without a name shows up as `unknown`
in the dump, which is better than a silent misalignment.

## `SLOW_COMMAND`

8 ms is one frame at 60 fps and matches the repository rule "one synchronous slice at
most 8 ms" (see `HANG_GRACE`).

## `SLOW_REPORT_INTERVAL`

Why rate limit: commands such as `get_param_frames` run 30 times per second while
dragging; reporting every run would drown the log, and the point of this reading is to
find the one offender before drowning.

## `EXTERNAL_WAIT_NS` and `ExternalWaitScope`

The counter is per thread because `guard_command` timing is thread-local and the dialog
guard of a `spawn_blocking` command only affects its own blocking thread.

Why the dialog wait is subtracted from slow-command timing: the 6505 ms of
`open_vocalshifter_dialog` was not a busy main thread but a dialog waiting for the user
to pick a file. Recording it as `[main-thread] slow sync command` is a false reading (it
is not even on the main thread: the command runs in `spawn_blocking`).

## `note_slow_command`

Synchronous commands run inline on the window message pump, and "how long did it take"
was never observed before: the field only showed the log stopping, not which command
held the pump.

Only the real pump thread is reported: `guard_command` also wraps commands inside
`spawn_blocking` (for example the modal dialog `open_vocalshifter_dialog`, 6505 ms).
That thread is not the main thread, so reporting it as `[main-thread] slow sync command`
would be false.

## `enter_command`

Called by `commands::common::guard_command` before the command body. That is the single
entry of all synchronous commands, so "current command" has exactly one writer.

Why only the pump thread: `async` commands hand the body to the blocking pool but
`guarded` still reaches this function. Without the filter a background command would
overwrite the one really running on the pump thread and the hang dump would name the
wrong command.

## `install`

Why `&AppHandle` and not a global singleton: the watchdog posts closures and needs a
clonable handle. Hiding it in a global would make tests impossible to construct and
turn "install once" into an unwritten convention.

## `watch_loop`

- Three consecutive stalled rounds are required before writing a dump. A single missed
  beat may be a legitimate long task (model session build, one large IPC); three rounds
  (about three grace windows) without progress is evidence of a hang. The dump is
  evidence for humans, so it is better to be two windows late than to write a false file.
- Order matters, dump first and log second. The logging system itself can be the
  culprit: a `log::error!` blocked on the writer would keep the only evidence from ever
  being written. On 2026-12-05 03:48 exactly that happened: 0 `hang-*.txt` files, 0
  `[main-thread]` lines, yet Windows flagged the process as Application Hang.
- While waiting for recovery the loop looks once per second and does not spam (a 30 s
  hang leaves two lines).
- The alive line is logged every `ALIVE_LOG_INTERVAL`. The absence of that line and the
  presence of `hang-*.txt` are two different failures that used to look the same.

## `write_hang_dump`

Why copy the log tail: the log file is rotated on the next start and pushed out by the
limit of 5 files, while this dump lives in the same directory, carries a timestamp in
its name, and the user can take it along when reporting a bug.

Why `try_flush_logs` and not a blocking flush: the writer may be held by the very thread
that is stuck, and "the writer is stuck" is one of the situations to report. Waiting for
it would mean never writing.

The `stage:` line is the main product of the investigation: the command name says which
command, the stage says which step.

The log queue line separates two cases: queue at its cap with a growing drop counter
means the logging system cannot keep up (part of the evidence); an empty queue means log
writing has no backlog and the problem is elsewhere.

## `read_log_tail`

Reads the last `limit` bytes of the current log file. It may start mid-line on purpose:
half a line is better than dropping the whole segment.

## Tests

`commands_and_stages_are_tracked_only_on_the_pump_thread` is a single test because
`MAIN_THREAD` is a process-wide `OnceLock` written once and tests run in parallel; two
tests would each treat the other's pump thread as a background thread. Its key half
checks that other threads cannot overwrite the command or stage: `async` commands run
their body on the blocking pool but still reach `enter_command`, and without the filter
the dump would name a command that never ran on the pump thread. It also checks that
commands on the blocking pool are not reported as main-thread slow commands
(`note_slow_command` must test `on_main_thread` first).
