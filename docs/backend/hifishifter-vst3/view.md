# view.rs

Source: `backend/hifishifter-vst3/src/view.rs`

The native VST3 view ABI implemented against the locked `iplugview.h`; it operates only on its own
child window.

## `View::native`

The platform view handle. `None` = not attached yet or already removed.

Why `Rc` and not `Box`: geometry, focus and key handling all need to take it out first and release
the view lock before calling it (host callbacks re-enter synchronously). `Rc` makes "taking it out"
a clone.

## FFI guard comment (all entry points)

Every entry here is called by the host: a panic crossing the boundary is an abort (host crash). It
is caught, converted into `K_RESULT_FALSE` (or `0`) and logged; this is the uniform discipline of all
entries (`thread-model.md`).

## `platform`

Why the line is logged: "which platform type the host asked about and what we answered" is the
first scene of an empty panel. If REAPER asks for types we all reject, it never calls `attached`
and nothing appears in the log, which is the hardest form to self-diagnose. It is rate limited per
type, so steady state does not flood the log.

Platform coordinates: macOS gets an `NSView*` with logical points (`iplugview.h`); Linux gets an
X11 Window ID with XEmbed support and physical pixels.

Wayland (SDK 3.8 `WaylandSurfaceID`) is accepted but can only open a floating window. Why not
return `K_RESULT_FALSE`: WebKitGTK has no public API to render a `WebKitWebView` into an external
`wl_surface` (see plan `6.9`). Refusing the platform type leaves the host panel empty with no UI at
all; accepting it makes us open our own top-level window, which is functional but not embedded in
the host. The trade-off is documented on `GuiFidelity::FloatingWindow`.

## `attached`

Why the refusal is logged: reaching it means the host gave a platform type we do not recognize (or
the parent is empty). It is the evidence of "the host wanted to open a window and we refused", which
used to be completely silent.

Creating the native view synchronously notifies the host (`WM_PARENTNOTIFY` of `CreateWindowEx`,
the XEmbed handshake), so the view lock must not be held. The parent is either an embeddable parent
window or a case where we can only open our own window (Wayland). The host `IPlugFrame*` is used on
Linux to query `Linux::IRunLoop` (see `gui/linux.rs`) and ignored on the other two platforms; a
typical host calls `setFrame` before `attached`. During creation the host may already have called
`removed` (or `attached` again), in which case this result is stale.

Why `Unavailable` is a conclusion, not an error: when the host cannot get a GUI, it sees an empty
panel plus one searchable reason in the log. `attached` must honestly return failure, otherwise the
host thinks the panel holds a usable editor (see plan section 3.4).

Why the floating-window line is separate: a floating window is a lossy degradation. The pump is not
on the host thread, and the merge granularity of the host's Undo gets coarser. When a user reports
"one undo goes back two steps" this line is the key clue.

## `removed`

Move out of the lock first, then close: `DestroyWindow` / COM `Close` can re-enter the host
synchronously.

## `EnterExit`

Entry guard: one log line on entry, one on leave.

Why it exists: when the host is frozen the log stops at the last entry that was entered without a
matching leave. That line is the answer, with no need to guess which callback it was or to watch the
scene while reproducing.

Why rate limited per key: `on_size` / `get_size` enter and leave in pairs at high frequency inside
the negotiation loop of interactive resizing (the host converges on a size by round trips of
`getSize` / `onSize`). Writing each one synchronously to disk would flood the log and is
high-frequency IO on the UI thread (contrary to the assumption of `linux.rs` that "the marker of
each entry does not flood"). It goes through `emit_limited_key` (one line per 10 s per key): in a
freeze, what is needed is "the first entry never saw its leave", and rate limiting preserves that.
The cost is that entries and leaves inside a 10 s window are no longer logged one by one in pairs,
which only affects how the log reads, not the judgement of "which entry it stopped in".

Why the level is debug and not "Info + rate limit": the rate limiter serves only Warn/Error. This
line used to be `emit_limited_key(Info, ...)`, which was invisible at the level in effect then, so
the deliberately added "where is the host frozen" diagnostic printed nothing while looking alive.
Per-callback enter/leave is pure tracing information: it is controlled by the log level
(`HIFISHIFTER_LOG=debug` turns it on) and needs no extra rate limit layer.

Why enter and leave use separate keys: sharing one key would let the rate limiter merge them into
"only entries are seen". With one key each, "the last entry has no matching leave" can still be read
during burst limiting. Each call already allocated through `format!`, so this adds no new order of
overhead.

## Host-thread pump (`get_size`, `on_size`, `set_frame`)

The host calls view callbacks only on its own model/UI thread, while editor commands run on the
plugin's private GTK thread and the session actor thread. The host API recognizes only that thread,
so here, and in the beat registered with the host through `plugin_register("timer")`, are the only
two entries through which `host::marshal` can obtain the host thread. View callbacks come only when
the host rearranges windows, so this is not the main driver, but it is the one that does not depend
on the host supporting any extra capability.

## `on_size`

Record the new rectangle first, then do anything that can fail.

This line is the root cause of the "host freeze": the host converges on a size by round trips of
`getSize` / `onSize`. It calls `onSize` with a rectangle, then `getSize` must return the same one.
Before, any early return (invalid rectangle, or `resize` failing) left `state.rect` at the old value,
so the host forever saw "I set the size but the plugin does not accept it" and retried without end,
on the host's UI thread. The measured log was exactly this loop: `get_size x N -> can_resize ->
on_size -> get_size ...`. The host looked frozen (CPU not high, input not processed) but was really
stuck in this loop.

So the order must be: record first, then apply on a best-effort basis, and always return
`K_RESULT_OK`. Size negotiation is the host's control loop and the plugin must not be able to stall
it. An invalid rectangle (non-positive width/height) has already been recorded and the host corrects
itself in the next round. Why a failure is not returned: letting the host treat "apply failed" as
"negotiation failed" only makes it retry to death; the reason is logged, success is returned, and at
worst the UI size lags. When the pump is not on the host thread (floating window), this is the only
beat the host still comes back on.

The test of this contract expects `K_RESULT_OK` and not `K_INVALID_ARGUMENT`: `onSize` answering
failure makes the host retry without end (measured to pin its UI thread). The contract is "record
faithfully, apply best effort, always return OK", so an invalid rectangle must also be recorded and
read back unchanged by the following `getSize`.

## `set_frame`

A changed host frame (instance swap / re-docking) is also a beat of "the host is back".

## `can_resize` (probe)

With `HIFISHIFTER_FIXED_SIZE=1` the view declares "not resizable", so the host never enters the
size negotiation loop; used to decide whether "opening the FX window freezes" comes from that loop.
