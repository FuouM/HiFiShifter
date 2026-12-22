# thread_mark.rs

Source: `backend/hifishifter-plugin/src/host/thread_mark.rs`

Role markers for host threads: they turn "this thread must not take a GUI lock" into a
decidable fact.

## Why it is needed

The host enters our code synchronously on **its own UI thread**: WebView2 message callbacks,
`IPlugView` callbacks, the `plugin_register("timer")` tick, and ARA model callbacks. If such a
call blocks, the host stops pumping messages, and WebView2 delivery (`post_message`) only
advances because that thread pumps messages. So "we wait for a lock" and "the host waits for
us to return" can deadlock each other.

## Why not "host threads may take no locks at all"

That is too strong and cannot be enforced: the receipt table, the view table and the undo
block bookkeeping each have short locks whose critical sections are a few memory writes. What
must be forbidden is **waiting on a long critical section**, and the long one is the
timeline / document lock the session actor holds for the whole projection.

## Why the role is thread-local

"I am on a host thread" is a fact about **each thread**. A global flag would make worker
threads look like host threads, so they would skip taking a lock where they should take it,
which shows up as "edits never take effect". This is the same discipline as
`HOST_CALL_DEPTH` in `reentrancy`.

## `HostThreadRole`

The role names are **part of the invariant**: they spell out which threads count as host
threads. Constructing only the ones used today would let the next person who adds a callback
assume that unlisted threads do not count, so unused variants are allowed on purpose.

## `LongLock`

The locks are spread over `EditorSession` (timeline / history / loaded) and `DocumentSession`
(document transaction), and their types differ. The check only needs a name: a log line such
as "host thread tried to take the editor timeline" is enough, and the **prohibition** itself
happens at the call site. This enum lists the class of locks a host thread must not wait on,
not the ones wired up today (hence `allow(dead_code)`).

## `host_thread_may_not_lock`

Modes (`HFS_HOST_LOCK`):

| Value | Behaviour | Purpose |
|---|---|---|
| unset / `probe` (default) | logs one reading, **does not change behaviour** | field evidence: which command really waits on a lock |
| `refuse` | returns `true`, the caller degrades | acceptance check for "zero long locks on host threads" |
| `allow` | like probe but **logs nothing** | control experiment |

Why the default is probe, not refuse: `refuse` sends the caller down a "do nothing this tick"
degraded branch, and in the field that branch looks exactly like "the command had no effect".
Enabling it by default before any field reading proves that this lock is the one that hangs
would trade an unobservable degradation for an unproven cause. This follows plan section
2.7.6: **collect evidence first, then change behaviour**.

Why probe also logs: two hung sessions had no lock reading at all, because Drop-style guards
cannot see a call that never returns. Probe turns "the host thread did go for a long lock"
into a log line; it appears in the last lines before the hang, which is enough to tell the
three candidate causes apart.

## Test `a_webview_thread_may_not_lock_the_timeline`

Invariant: the WebView thread must not take the timeline lock. Every wait on this path stops
the host from pumping messages, which WebView2 delivery depends on; the field `AppHangB1` hang
was the end of this chain.
