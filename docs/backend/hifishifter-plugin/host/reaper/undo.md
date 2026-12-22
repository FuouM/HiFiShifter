# undo.rs

Source: `backend/hifishifter-plugin/src/host/reaper/undo.rs`

Shared host undo scheduling for a document: the GUI only touches main-thread APIs, and the
actor defers neural synthesis until the native history block has been closed.

## `State::gesture_ended_pending`

A gesture group ended while requests were still **in flight** (`end_group` hit a non-empty
`requests`).

Why it is recorded: at `end_group` the block cannot close yet (the request has not returned),
so the finish was left to the heartbeat `tick()`, which is starved by the `round_robin` budget
(about 500 ms for one round of 53 chains). The user sees "the undo point appears late". This
flag lets the last request finish the block **immediately** instead of waiting for the
heartbeat.

Why it cannot finish unconditionally in `finish_request`: non-gesture writes (slider drags)
rely on the 150 ms idle window to merge consecutive writes into one undo point; finishing
unconditionally would split one drag into dozens of undo points.

## `State::anchor`

Whether the next block (or the already open one) must write a P_EXT anchor.

Why: REAPER does not create an undo entry for pure plugin-state changes (measured: empty
blocks, marking dirty and `Undo_OnStateChange` all fail; only a real project state change
creates an entry). A parameter gesture only changes the plugin's own curves, so a minimal
reversible state change, the monotonic token, must be written before the block closes. Set
only for parameter gestures; blocks that really change host state (geometry, import) do not
need it.

## `UNDO_BLOCK_MAX_IDLE`

The longest a gesture may "hang" (no writes, no requests) before the watchdog finishes it.

Why an upper bound is needed: the lifetime of an undo block used to be decided only by
"did the frontend send end", and the frontend **deliberately sends no end** when `begin` fails
(see `withParamUndoGroup.ts`). That block then stays open forever: all later edits are merged
into the same undo point while `setDirty` has long been flushed by the 20 ms heartbeat, so
Ctrl+Z either does nothing or undoes a pile at once.

## `block_overdue`

Whether the block should now be force-closed. Why a pure function: the watchdog's whole
criterion is these two durations; burying it inside `Instant::now()` would make "how the
timeout is computed" untestable.

## `HostUndo::document`

Weak reference to this document: after a block closes, "the authority after this step" is
recorded into the undo journal (WP-4).

Why weak: `HostUndo` lives inside the document, and a strong reference would form a cycle
that leaks the document (timeline, parameter curves and PCM together).

## `HostUndo::pending_journal`

Queue of just-closed blocks left for the next tick to book.

Why a queue and not one slot: two consecutive gestures (or a parameter gesture right after a
host edit) may close blocks within the same 20 ms tick; one slot would silently overwrite the
earlier one, whose parameter snapshot would never get its host entry.

Why it carries `close`: the host cursor reading after the block closes is recorded
immediately after `Undo_EndBlock2` (see `UndoBlockClose`). Booking uses **this block's**
entry, not the cursor read at tick time: the user may already have pressed Ctrl+Z, and that
reading belongs to the next slot.

## `UndoRequestGuard`

Why it must be RAII: real host writes (creating tracks, importing, writing fields) sit between
`begin_request` and `finish_request`, and that path is full of `?`. Missing one
`finish_request` is not "one finish fewer": the request table stays non-empty forever, so
`HostUndo::pending` is always true, automatic synthesis is suspended permanently, and the
host undo block **never closes again** (the user's Ctrl+Z would undo a pile of unrelated
operations at once).

Why it holds `&HostUndo` and not `Arc<DocumentSession>`: it only needs that one object;
holding the document would tie "finish" to "the document is still alive", while `Drop` can
well run after the document closed.

## `HostUndo::close_block`

`setDirty` is **no longer** flushed before closing: the old implementation sent one
`setDirty` to each of the 105 chains here and got 0 `getState` calls, because the host does
not fetch component state at the moment of `Undo_EndBlock2`. The project dirty mark is now
declared once by `DocumentSession::note_project_dirty()` after publishing (plan WP-9),
independent of closing.

A snapshot of the authority must still be kept at close time: the host does not save the
curves for us, so the plugin must keep them itself, and the authority at close time is the
state "after this step".

## `HostUndo::take_pending_journal`

Takes "the block that was just closed" and hands it to the next tick for booking.

Why it may need to snapshot again: at close time the edit authority may be unobtainable (see
`deferred_journal`). The host tick holds **no document lock**, so the same `try_lock` almost
always succeeds here.

## Flush moved into `NativeHost::end_project_undo`

The flush lives in `NativeHost::end_project_undo`, the **only** call site of `(write.end)` and
the moment the host really decides "whether to write our state into the undo point". Putting
it here would only cover the "close in place" path, while the queue path (`Drop` on another
thread) would bypass it; half of the 16 "nothing to flush" cases in the field came from that.

## WP-4: leave an undo-journal entry at close time

The host does not save parameter curves for us (measured: `Undo_EndBlock2` takes only 4-5 ms
with 53 live instances, so it touches no plugin), so the plugin must keep the curves itself.
The authority at close time is the state "after this step"; the snapshot must be taken here,
because once the block closes the next edit changes it.

It must be `try_lock`: this path may run at the tail of a command that **already holds the
edit authority** (the `UndoRequestGuard` destructor is there), and `std::sync::Mutex` is not
reentrant, so a blocking lock would deadlock on itself. When it cannot be taken, record `None`
and let the tick snapshot it later.

## `HostUndo::set_label`

Why "next" and not "current block": the label can only be supplied at `Undo_EndBlock2`, while
the block is opened at the first real write. When a gesture starts the block may not be open
yet (an empty gesture must not create an undo record), so the label is stored first and
follows the block once it opens.

## `HostUndo::is_closing_block`

Both sources are needed: `closing` covers the paths where we finish on our own;
`undo_block_is_closing()` covers the **real** `Undo_EndBlock2`, which may be started by the
queue on the host thread (`drain_undo_ends`), when `closing` has long been reset.

## `HostUndo::begin_group`

Opens one gesture-group level. `anchor` true means the group only changes the plugin's own
state (parameter curves); the host creates no undo entry for it, so a P_EXT anchor must be
written before closing to make the host "see" this step.

A new group means a new gesture: the previous single-command edit may still sit in the 150 ms
idle window (groups and requests are empty, only a block remains). If it is not closed first,
the new group's first write merges into that block: two gestures leave only one entry on the
host stack, and one undo reverts both.

When the block is already open (the previous non-parameter edit is still in the 150 ms idle
window), the anchor must be attached to that block, otherwise this gesture merges with the
previous one and never gets an entry.

## `HostUndo::end_group`

When a gesture ends, an unused label is voided (otherwise it would attach to the next
unrelated write). It is voided only at the **outermost** level: in a nested group the inner
one ends first while the outer has not opened a block yet; clearing the label there would
lose the name of the whole gesture, leaving only `HiFiShifter` on the host undo stack.

With requests still in flight the block cannot close now, but "the gesture has ended" must be
remembered, otherwise the finish waits for the heartbeat, which is starved by the budget.

## `HostUndo::begin_request`

Before opening a new block, the "end requests" queued by an earlier block on another thread
are honoured first (those blocks were queued by `Drop` on non-host threads, see
`HostUndoBlock::drop`). This is exactly the moment a new block is about to open: without
closing them first the host would merge the new edit into the still-open block.

Hard constraint: `checkpoint:false` means "join the currently open block". Letting it through
with no block would place the write outside the host history (it could never be undone).
Reject instead of silently opening a block for it: that would make the caller believe it is
inside a group while the undo boundary is not what it wanted.

Parameter-write commands (single-command gestures without an explicit `begin_undo_group`)
also need the anchor.

WP-4: capture a baseline before the block opens. "Undo the first step" must return to the
state **before** the edit, while at close time the authority is already post-edit; this is the
only moment it can still be obtained. Whether to capture is up to the document (not needed
when the journal already has a baseline).

The race with `close()` must be settled here: `begin_project_undo` posts to the host thread
and waits in place, and during that time `close()` may well finish (it sets `closing` and
finishes all requests in flight). The old implementation took the lock and directly assigned
`state.block = Some(block)`, putting the block back into an **already finished** state that no
path would ever close, so the host undo block stayed open forever. Dropping the block runs
`HostUndoBlock::drop`, which really ends it.

When the block failed to open, the anchor flag is handed back so the next write still belongs
to the same gesture.

The last write of an already ended gesture finishes immediately, without waiting for the
heartbeat (see `gesture_ended_pending`).

## `HostUndo::close_overdue_block`

Force-closes the block when due and clears any gesture groups still hanging.

Why groups are cleared: the early-return conditions of `finish_if_idle` include "a gesture
group is still open". That is right (a normal gesture must not be split by the 150 ms idle
window), but a group that will **never get an end** would make it refuse forever. The
watchdog's meaning is exactly "this gesture no longer counts".

## `HostUndo::finish_for_history`

When the block is already closed, "the gesture waits to finish" is void by itself.
