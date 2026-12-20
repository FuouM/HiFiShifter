# temp_sweep.rs

Source: `backend/hifishifter-plugin/src/editor/temp_sweep.rs`

Sharded sweep of temporary sub-directories in the local data directory.

## Why it is needed

`pcm/{namespace}` and `webview/{profile}` create a new directory per session/process and only
clean it up in `Drop`. When the host is killed, the plugin is unloaded or the process crashes,
`Drop` does not run and these directories stay forever. On user machines `webview` was seen
accumulating 147 directories and about 7.1 GiB, with no reclaim point anywhere in the
repository. At startup it scans by "is the owner process still alive" and deletes the
directories of exited processes.

## Why it must be sharded

`remove_dir_all` is not constant-time on Windows: a WebView2 profile is a large number of
small files, so removing one directory can take hundreds of milliseconds to seconds. It used to
run synchronously inside `EditorSession::new`, a call site that holds
`DocumentSession::transaction` and runs on the host UI thread, so a single project reopen
could trigger the 30 s IPC timeout of `get_runtime_info`.

It now does only two things:

1. [`sweep_step`] handles **one** directory per call, called from the idle tick of the session
   actor.
2. It first `rename`s the directory to `.deleting-{pid}` (milliseconds), then runs
   `remove_dir_all`. Even if deletion fails midway or the process exits, the next round
   recognises "a directory already decided for deletion" by this marker.

## Why it must rescan **periodically**

The earlier implementation set `done` when the queue emptied and never scanned again. The one
transient fact "the owner was alive at the first scan" then became the conclusion for the
whole session: if the user quit and reopened REAPER mid-session, the previous profile stayed on
disk forever. It now rescans every `RESCAN_EVERY`; the cost is two directory reads.

## How "owner exited" is decided

The owner PID is in the name (`view-{pid}` / `hfs-ui-{pid}-{n}-`). Three cases:

| Case | Criterion | Action |
| --- | --- | --- |
| PID does not exist | `OpenProcess` reports `ERROR_INVALID_PARAMETER` | stale |
| PID exists and its **creation time matches the directory's age** | process creation time ~ directory creation time | alive, keep |
| PID exists but its **creation time is later than the directory** | process is newer than the directory | PID reuse => stale |

The third case is the **exact** PID-reuse criterion: Windows reuses PIDs, so "PID 1234 is
alive" may well be a different process. The old implementation could only fall back on "the
directory is older than 7 days", which is both too long (a big profile occupies disk for a
week) and only applies to names whose PID **cannot be recognised**. After comparing creation
times, directories with a known PID can also be judged stale, with no time threshold.

## Why access denied means "alive"

`OpenProcess` reports `ACCESS_DENIED` for processes at a higher integrity level, which does
**not** mean the process does not exist. Treating "cannot tell" as "exited" would delete the
profile of another host process that is still open, damage that cannot be rolled back. It is
better not to delete.

## Why failing to delete is not an error

The directory may be in use by another process's WebView2. A failed deletion is left alone:
the next round (next scan) tries again, instead of failing plugin startup.

## Why failures carry a reason

"Cannot delete" has three entirely different causes: in use (the next scan heals it), permission
denied (never heals on this machine) and path too long (unrelated to the host). The field only
had one counter, `reclaimed=0 failed=234`, while the disk held only 61 directories: the counter
could not answer "why" and evidently counted **attempts**, not directories. So `failures` is a
"path -> reason" table deduplicated by path, and the summary line groups by reason (see
`sweep_reason.rs`).

## `DELETING_MARK`

Why a suffix and not a prefix: it must preserve the owner PID in the original directory name.
`pid_after_prefix` only recognises prefixes, so a marked directory goes down the "no owner"
branch, and `is_marked_for_deletion` judges it deletable directly, without waiting 7 days.

## `RESCAN_EVERY`

Why 60 s and not every tick: a scan is two `read_dir` calls plus one process query per entry,
about 1 ms for 147 directories. Once per 60 s is below the noise, and a 60 s lag has no effect
on "delete the profile of a session that has already exited".

## `ScanStats`

Why it also records "why nothing was deleted": this line used to read only `dirs=150 stale=0`,
which says "scanned, deleted nothing" but not **why**. The real cause was a wrong criterion: the
owner processes of 147 directories had long exited, yet the criterion judged them all alive.
With the three verdicts counted separately, the next real-machine log shows at a glance whether
"all judged alive" or "all permission denied".

## `SweepState::failures`

Why not a count: the field reading was `reclaimed=0 failed=234` with only 61 directories on
disk. `failed` exceeding the number of directories meant the same directory was recorded 3-4
times (it failed in four rescans). The attribution and deduplication rules live in
`crate::editor::sweep_reason`, where ordinary unit tests can guard them; this module compiles
under `#[cfg(not(test))]` because a test process must not delete real user directories.

## `sweep_step`

Call site: the `recv_timeout` timeout branch of `EditorSession::run`, so it only runs when the
queue is idle. One directory at a time spreads "delete 7 GiB" over many 100 ms ticks, and the
command queue always gets a chance to be processed first.

Log only on change: in steady state every 60 s scan yields the same reading, and logging each
time would flood the diagnostics file. The first scan must log, since it is the only reading of
how much has accumulated.

Why a separate thread for the disk-usage report: walking 7 GiB takes seconds. That reading only
serves diagnostics and must never run on the session actor, which is the very reason this
module exists.

## `collect_stale_dirs`

Two more **unbounded** caches were measured (`capture\`: 5194 files, 415 MiB; `transfer\`: 4
files, 24 MiB; no reclaim point anywhere in the repository). They differ from the two
directories above only in that the criterion changes from owner to age, so they reuse the same
queue and the same tick; no new thread.

## `collect_aged_files`

Why age and not "keep only the newest per take": the take in `capture-{take}-{nonce}.hfscap` is
a GUID that itself contains `-`, indistinguishable from the separator. Grouping by prefix would
one day take **two different** recordings for the same one and delete the one in use. Deleting
by age relies only on file-system timestamps, so a misjudgement means "kept a few days longer",
not "deleted live data".

## `OwnerVerdict` and `ProcessProbe`

Three states are needed: "cannot tell" and "does not exist" must stay apart. Deleting a
directory on the former causes irreversible damage; not deleting on the latter only costs disk.

## `remove_stale_dir`

Rename first, delete second. Why there is no fallback to in-place deletion: a failed rename has
almost only two causes, the directory is in use or permission is denied. In-place deletion in
the first case would **partially delete** a live profile (WebView2 would then fail in assorted
ways), and fail the same way in the second. Neither should be done; leave it for the next scan.

## `process_probe`

The criterion is the **exit code**, not "can it be opened". This is the only real bug fix in
this module.

Windows does **not** reclaim the PID and process object immediately after a process exits: as
long as anything else references it (a WebView2 browser process, Task Manager, an unclosed
handle), `OpenProcess` still **succeeds** and `GetProcessTimes` still returns **the creation
time from when it was alive**. "Can it be opened" is therefore **always true** for a zombie
process object.

Measured (one machine, 147 `view-*` directories): all 147 owner PIDs had exited, yet
`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` **succeeded for all** of them and
`GetProcessTimes` returned a creation time for all of them. The old criterion judged all 147
directories alive and deleted none (7.4 GiB accumulated on disk). For comparison, this
process's `GetExitCodeProcess` is `STILL_ACTIVE` (259), while the 147 returned 0.

So the correct criterion is: **only `STILL_ACTIVE` from `GetExitCodeProcess` means alive**; any
other value (including 0) means exited. It holds for "zombie object" and "PID reuse"
**together**: a reused PID is a new process whose exit code is 259 but whose creation time is
later (the caller checks that separately).

Why `PROCESS_QUERY_LIMITED_INFORMATION`: `SYNCHRONIZE` is denied across integrity levels, while
this function answers "who is this PID right now", for which `QUERY_LIMITED_INFORMATION` is the
minimal permission designed.
