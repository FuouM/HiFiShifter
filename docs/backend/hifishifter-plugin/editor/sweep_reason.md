# sweep_reason.rs

Source: `backend/hifishifter-plugin/src/editor/sweep_reason.rs`

Attribution and counting of sweep failures: a pure module that ordinary unit tests can cover.

## Why a separate file

`editor/temp_sweep.rs` is compiled with `#[cfg(not(test))]`, because a test process must never
delete real user directories. The cost is that no criterion in that file appears in
`cargo test`, so a defect such as "all failure reasons are recorded as the same one" would turn
no test red (the same trade-off as described in the comments of
`editor::TEMP_SWEEP_TARGETS`). The decision layer of "how to attribute and how to count
without duplicates" therefore lives here: it does not touch the file system, only strings and
numbers, and can be called directly from tests.

## What question it answers

The field reading was `webview profiles swept: reclaimed=0 failed=234`, while the disk held
only 61 directories. A counter with no attribution that counts "attempts" leaves the next round
guessing: is the directory in use, is permission missing, or is the path too long? The three
need entirely different handling, and only "in use" heals itself when the process exits.

## `OS_BUSY`

Why split by platform: Windows uses `ERROR_SHARING_VIOLATION`(32) / `ERROR_LOCK_VIOLATION`(33),
Unix uses `EBUSY`(16) / `ETXTBSY`(26). A wrong name only adds one `other` to the diagnostic
line and changes no deletion behaviour: the rule is always "if it cannot be deleted, leave it".

## `classify_io`

"Not found" counts as success: the target is no longer on disk, so the purpose of the sweep is
met. Recording it as a failure would keep queueing it for the next round.

## `FailureTally::record`

Why deduplicate by path: the same directory fails many times in one round (every rescan
queues it again), so the count would climb far above the number of directories on disk; in the
field 61 directories read as `failed=234`. The count should answer "how many directories were
not removed", not "how many times did we try".

Why one line per reason: when 61 directories are held by the same process, 61 identical log
lines only flood the diagnostics file; "the first example" is enough for a person to recognise
which process it is.
