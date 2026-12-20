# log_limiter.rs

Source: `backend/hifishifter-kernel/src/log_limiter.rs`

Rate-limited logging primitives.

## Why it lives in the kernel

Kernel modules (renderer, pitch analysis, caches) use `crate::log_warn_limited` /
`crate::log_error_limited` heavily. These call sites sit on loop / callback / per-poll paths
and, unlimited, would flood the log and eat the rotation quota. The limiting itself is
independent of the host: it needs only the `log` crate and one process-wide hash table, so it
belongs in the kernel.

The app-side file log / stderr tee stays in `backend/src-tauri/src/logging.rs`; that module's
`emit_limited` now delegates here, so both sides share one limiter state.

## `DYNAMIC_KEY_CAPACITY`

Keys come from runtime data (method name + error summary), and a host that keeps failing can
create thousands of distinct keys within minutes. Without a bound this would hang an unbounded
hash table on the process, the very "log flood" this module guards against in another form.
32 keys are enough for the real case of several error classes flooding at once; beyond that the
stalest key is evicted.

## `emit_limited_key`

Why it exists instead of continuing with `(file, line)`: the key of `emit_limited` is a
compile-time fixed call site. When one call site is driven by runtime data (for example
"invoke failures reported by the frontend", where every method name is a new error class), all
content lands in the same bucket. A bucket that is too coarse swallows genuinely new errors, and
one that is too fine (a `line!` per line) cannot cover dynamic method names. Here the caller's
key (such as `"invoke_failed:plugin_get_apply_state"`) buckets the output so each error class is
limited independently.

Why the key set is bounded: see `DYNAMIC_KEY_CAPACITY`; evicting the stalest key keeps "there
are always new errors" from turning the table into a memory leak.

## `emit_limited_lazy`

`emit_limited_key` takes `(level, key, format_args!(...))`, so callers build the arguments
before knowing whether the line is output. That does not matter for cheap arguments like
`regions.len()`, but it is expensive for call sites that walk a whole container to assemble an
array (printing the full `clipStartsSec` every round, assembling `document-derived` every
100 ms): the limiter suppressed only the output while the CPU was spent in full. That is the
other half of the "rate limiting is the cure" anti-pattern; limiting should be only the last
safety net, not a performance plan.

## `emit_on_change`

Why this reduces density rather than limiting once more: in steady state these readings are
constant (`past_end` stays the same number, the version-comparison conclusion stays "skip").
Rate limiting compressed 33 421 calls into 37 lines but did not save a single call; edge
triggering saves the construction and output after the call as well, and what remains is the
useful line, the moment the value changes.

## `emit_pass_summary`

Dedup by count change rather than by time: per-entity points (one line per clip) want "every
one visible", while the summary of a pass wants "what happened in this pass". When two passes
have exactly the same counts, the second line carries no new information; once a count
changes, it is the only line worth reading.
