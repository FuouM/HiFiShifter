# write.rs

Source: `backend/hifishifter-plugin/src/host/reaper/write.rs`

Main-thread write entry points that were checked against the official REAPER API. GUIDs come
from real direct take bindings; the active project is never guessed.

## `ITEM_REBUILD_REFUSED`

The **verbatim** error when the host refuses to rebuild an item (`SetItemStateChunk` returns
false). It is a constant of its own because it is not "we wrote it wrong" but a host policy:
an item carrying an **online ARA FX** never accepts a whole-chunk rebuild (field evidence in
`super::take_env`). Callers use it to tell "this path does not exist on the host" from "our
chunk is malformed"; only the former may fall back to host actions.

## `UndoReading`

One host undo reading: index + stack depth + the anchor of the current project state.

Why the anchor: REAPER 7.85 has no usable per-entry state reading, and indexes are **reused**
after undo (undo to k, edit again, and the new entry takes k+1). The index is only a seat; the
real entry identity is the `P_EXT:HiFiShifterUndoAnchor` value a parameter gesture writes in
the same undo block. It is restored together with the project state by undo/redo, so the old and
new entries on the same seat carry different tokens.

## `undo_label`

The `Undo_EndBlock2` label: `HiFiShifter` or `HiFiShifter: <gesture name>`. Why it is
sanitised: the label goes into the host's own undo stack (shown in the host UI) and the gesture
name comes from the frontend and could be any string. Keeping only ASCII alphanumerics and a few
separators, truncated to 40 characters, keeps an overlong or control-character string out of the
host history.

## `TakePitchWrite`

What one take pitch write **actually touched**. The three write paths differ in host cost by an
order of magnitude:

- the envelope object already exists: only `SetEnvelopeStateChunk`, **no** `UpdateItem` needed;
- a host action creates the envelope: the item structure changed, `UpdateItem` is required;
- the item chunk is rewritten byte by byte: `UpdateItem` is required as well.

The old code returned `Result<(), _>` on all three paths, so callers could only call
`UpdateItem + UpdateArrange` unconditionally. `UpdateItem` calls back all ARA instances (53)
synchronously, so 52 automatic writes meant 52 full rounds of callbacks; in the field the host
playback position froze for 4311 ms.

## `HostClipTarget::read_midi`

Three return values: `Ok(None)` = the take is not MIDI; `Ok(Some)` = read (possibly empty);
`Err` = the host says it is MIDI but it cannot be read. See the header of
`NativeHost::read_midi_take`.

## `HostClipTarget::note_auto_fade`

Records "the auto crossfade the plugin wrote for this item" (see `NativeHost::model_auto_fades`).
Why it sits on the target: it needs the item identity and the host adapter, both of which
belong to the target; forwarding here keeps `host_edit` from reaching into `NativeHost`
internals.

## `UndoBlockClose`

Result after a host undo block closed: the `Undo_GetCurEntry` reading (or "no undo API").

Why it is shared: the block may close in a `Drop` on another thread (queued to the host thread
and closed there), while the ParamHistory booking needs to know which host entry **this
block** maps to. Reading "the current cursor" on a service tick would record "the user pressed
Ctrl+Z right after the block closed" as this block's entry (booking an undo as a booking). So
the reading is taken at the moment the block really closes, and booking only reads that slot.

## `HostUndoBlock::label`

The label of this undo record (the second argument of `Undo_EndBlock2`). Why it travels with
the block: `Drop` may run on another thread and the host thread closes the block later; a label
stored elsewhere (say "the current gesture") may already be overwritten by the next gesture,
leaving two same-named records in the undo history.

Reader: after closing, the label goes into the undo journal; it is the name the user sees on the
host undo stack, so the journal and the UI must share one source.

## `HostUndoBlock::drop`

`Undo_EndBlock2` may only be called on the host thread, while `Drop` can run on any thread
(actor thread, command thread, error paths). The old code simply returned in that case,
silently. The consequence is not "one fewer undo record" but **the block staying open**: the
host's next `Undo_DoUndo` merges all later edits into one step (one undo wipes a large area),
and the automatic render's `host_undo.pending` stays true forever, starving synthesis.

The right handling is to **queue to the host thread** and let its next tick close the block.
Why not `on_host` in place: that **blocks** waiting for the host thread to pick the task up,
and `Drop` may be running on a lock the host thread is waiting for; one workspace test hung
forever this way. Queuing is asynchronous: the caller returns immediately and the host thread
closes the block on its next tick.

## `UNDO_BLOCK_CLOSING`

Whether we are inside `Undo_EndBlock2` right now (the host calls `getState` synchronously).
Why a process-level atomic: closing is initiated by `NativeHost`, while "should a
**document-level** full snapshot be handed over" is decided in `ExtensionOwner::encode_state`;
no object reference connects them (one document has dozens of instances, each with its own
`HostUndo`). "Closing a block" is a **global** fact anyway: `Undo_EndBlock2` is one host call.

## `UNDO_BLOCK_GET_STATE_CALLS`

Count of host `IComponent::getState` callbacks during the close. Why count it separately:
"does the host write our curves into the undo point" was disproved twice by sessions
(`[undo] snapshot scope=document` appeared 0 times), but that reading only proves "our branch
did not run", not "the host never came to fetch". The remedies differ: the former is a wrong
criterion on our side (fixable), the latter means the host does not intend to store it (only the
plan can change). Process-level atomic for the same reason as `UNDO_BLOCK_CLOSING`.

## `AnchorApi`

The three entry points needed to write the host undo anchor (CountTracks / GetTrack /
GetSetMediaTrackInfo_String). Why a bundle: the folder read-only API documents "never writes",
while the anchor must write `P_EXT`; a separate bundle makes "this is the only entry that writes
track text" a type-visible fact.

## `anchor_token`

Derives a 64-bit anchor token from (nanosecond time, pid, in-process counter). Why not a counter
starting at 1: anchors are saved with the project file across sessions, and restarting from 1
would collide with anchors in an old project (an old step would be claimed by a new step's
token). Time + pid give cross-process uniqueness and the in-process counter prevents duplicates
within the same nanosecond.

## `NativeHost::write_undo_anchor`

Writes a random `P_EXT:HiFiShifterUndoAnchor` token on the first track.

Why: REAPER's criterion for an undo entry is a project state change (measured with 1.4: an
empty block, `MarkProjectDirty` and `Undo_OnStateChange` all create no entry; writing a P_EXT
string does). The token is not just "let the host see this step": it is restored by undo/redo
and is the **only identity** that tells the new and old entries on the same index seat apart
(see [`UndoReading`]).

Returns the token itself on success; `None` on write failure or when not on the host thread.

## `NativeHost::read_undo_anchor`

Reads back the anchor token in the current project state. It scans track by track, not only the
first one: the user can insert or delete top tracks so the first track changes; which track
holds the anchor does not matter, only whether the **current project state** has a valid token.
The first value parseable as `hfs2:<16hex>` is returned; the old format (plain decimal) is
ignored.

## `NativeHost::can_write_direction`

Whether the take **play direction** (reverse) can be written back.

Why `geometry` is not needed: reversing only changes structure (SOURCE SECTION + SOFFS) and has
nothing to do with the per-field setters. Requiring `geometry` would lock out a path that works
(and vice versa).

Why the criterion is still `item_state`: two implementations really land: a whole chunk rewrite,
and the host's own toggle action (see `host_edit::write_take_direction`). The latter is the
fallback when the host rejects the former, and the check of "which direction is it right now"
(a second criterion besides `PCM_Source_GetSectionInfo`) and the main item-chunk path both sit
on this API family; without it there is no trustworthy starting point.

## `NativeHost::can_write_pitch_envelope`

Whether the take **pitch envelope** (REAPER's PITCHENV) can be read and written.

Why the same criterion as reverse: the write itself has a nearer path
(`GetTakeEnvelopeByName` + `SetEnvelopeStateChunk`, bypassing the chunk), but "create one when
missing" must borrow a host action, and the criterion for "is there an envelope, are there
points" plus the whole fallback without an envelope API are built on item state. Without
`Get/SetItemStateChunk` both paths are unavailable, with it both are available; splitting into
two bits would only create two booleans that always have the same value.

## `NativeHost::queue_undo_end`

Queues an "undo block that must end on the host thread". Why a queue and not a blocking
post: see [`HostUndoBlock::drop`]: a blocking post self-deadlocks when `Drop` runs on a lock the
host thread is waiting for. The queue is drained by the host thread's next
[`Self::drain_undo_ends`].

One entry per project: a block ends only once, so queuing it again is pointless. The label is
taken from the first non-empty one: the block opens once, and the earlier queued entry carries
its true label.

## `NativeHost::end_project_undo`

Ends an open host undo block (**host thread only**). It is a method so that
[`HostUndoBlock::drop`] can close the block from **another thread** too: it then posts this call
to the host thread instead of giving up in place.

The label is a brand name, not copy: the backend holds no UI copy (see the same-named convention
in `model.rs`). This is written into **the host's own** undo stack and shown in the host UI; a
stable product name suits better than a description that may go stale. The frontend localises
`history_op_` only for records with `backend === "local"`; host records are shown as is.
`HiFiShifter: <gesture name>` lets the host undo history answer "what was this step"; only ASCII
alphanumerics and spaces are kept from the gesture name, to avoid writing arbitrary user text
into the host stack.

The cursor is read once before the block, the first decisive reading of the plan. It answers
three questions:

- `get_state > 0`: the host really came to fetch our state at close time;
- `before != after`: the host **added an entry** to its own undo stack for this block;
- `before == after`: the host created no entry for us, and parameter curves can only be kept by
  the plugin itself.

The third question was never answered before: two sessions only proved that "our
`scope=document` branch did not run", and "did not run" can mean a wrong criterion (fixable) or
that the host does not intend to store it (only the plan can change). This reading must exist
before any behaviour change (see the A/B branches of `ParamHistory`).

Clearing before closing: the cursor is read and the counter cleared once before and once after,
so all `getState` callbacks fall inside "this one close".

`setDirty` is **no longer** flushed here: the old code sent one `setDirty` to **all 105 chains**
before closing (field readings `re-declared dirty on 105/105`, `flushed=42/105`) and got 0
`getState` calls in return: REAPER 7.85 does not fetch component state at the moment of
`Undo_EndBlock2`, and `setDirty` only buys "the project is dirty". Since it sat right next to
`Undo_EndBlock2`, every log read as if "the undo point carried our state", which was the source
of the previous misjudgement. The project dirty mark is now declared once (one chain) after
**publishing** by `DocumentSession::note_project_dirty()` and flushed by the 20 ms heartbeat;
its position is independent of closing.

Anchor: making the host "see" this step. REAPER 7.85 measured: an empty
`Undo_BeginBlock2`/`Undo_EndBlock2` creates no entry, its criterion is a project state change.
Writing a private P_EXT string on the first track is the only minimal reversible state change
(verified with the 1.4 ReaScript probe: n 1 to 2 to 3, undo restores the old value). It stores a
single monotonic counter and **carries no curve data**.

`closing` must cover this whole stretch: `Undo_EndBlock2` calls `getState` **synchronously**,
and its payload must then be the document-level full snapshot (see
`ExtensionOwner::encode_state`).

After `Undo_EndBlock2` the entry just created is the current entry, so its wall-clock time is
recorded here. The timestamp is only a display cache; if it cannot be read, so be it (no write
path is blocked). The reading above is reused: one fewer `Undo_GetCurEntry`, since the close path
would otherwise enter the host API once more besides the 105 chains while the answer was just
obtained.

## `NativeHost::undo_moved_back`

Reads the host undo cursor once and answers "did it just **move back**".

Why this is the only provable criterion: when `setState` arrives, "the host replays its own undo
stack" and "the host hands over the same payload again" have exactly the same shape: neither
enters an ARA edit session and neither passes through the plugin's own undo button. Their only
objective difference is the **cursor direction**: replay makes it smaller, a repeat delivery
leaves it still.

Returns `None` when the host has no undo API or we are not on the host thread; the caller then
falls back to "is this payload identical to the live state"; `Some(true)` = moved back;
`Some(false)` = not.

The first observation always counts as "did not move back": without a previous reading there is
no direction, and treating it as moving back would judge the first payload of every project
open as a replay.

Reading: `entry` answers "where does the undo stack stop", `anchor` answers "is that entry still
the original one": the host stack truncates at the rewind point and new entries reuse old
indexes. Looking only at the index would take a new entry for our old one and "resurrect" a curve
that was already undone (see `render::param_history`).

Host thread only: these are host APIs. Off the host thread it returns `None` and the caller
retries on the next tick; this path never posts and waits (that would be a 250 ms budget).

## `NativeHost::undo_reading`

Reads one host undo reading; `fresh = true` skips the cache and re-reads the anchor.

Why the gate is a parameter: the normal path passes the caller's authorisation closure; the
diagnostic around closing a block passes `&|| true`, since the project handle was just
`validate`d and the reading is only used for one log line. Better to get a possibly stale number
than to lose the decisive reading "did the host add an entry for this block" because
"authorisation was revoked by our own reentry" (`[host] take skipped ... revoked by reentry`
invalidated a whole enumeration exactly like that).

Cache: 53 instances each read once per heartbeat; scanning P_EXT track by track every time would
make needless host calls. When both entry and num_entries are unchanged the cache is reused; the
close path uses `fresh` and writes the new reading back.

## `NativeHost::record_entry_time`

Records the wall-clock time (Unix milliseconds) of an undo entry created by this plugin.

Why entries with larger indexes are dropped first: REAPER's undo stack truncates at the rewind
point; after the user rewinds to index `i` and edits again, new entries from `i+1` replace the
old ones. Dropping all records larger than `index` keeps old times from being mismatched to new
entries.

Capacity: host entries are capped at 10000 (see [`Self::project_history`]); this table only
records entries created by the plugin and is bounded by the same limit, and it is dropped with
the document on `close`.

## `NativeHost::project_history` (entry times)

REAPER provides no time; only entries **created by this plugin** have a record (see
`HostUndoBlock::drop`). Unknown is always `null` (the frontend hides the time column) and never
falls back to 0, which would show 1970.

## `NativeHost::host_undo_redo`

Why undo/redo is wrapped: one undo makes the host roll back the whole project change, including
ARA region creation/destruction and `beginEditing`/`endEditing`, all synchronously inside this
call. Without the guard that callback would wait for the prepare worker, and the worker would
need the host thread again.

## `NativeHost::jump_history`

Converges by the **real distance**, not by a constant bound: the host only offers "undo one
step / redo one step", so jumping to any position can only walk step by step. The old code hard
coded `for _ in 0..10000`; a distance of 3 returned on arrival (harmless), but as soon as the
host **did not really move** (the entry was displaced, a block had pending writes) it repeated
the same undo ten thousand times, each a round of region rebuilds for 105 instances. The field
`[host] STALL history.jump for 2402ms` and `[host] call history.jump took 3321ms` came down this
path.

Now every step must make the distance **strictly smaller** or it errors out at once: not being
able to move is a fact, repeating it is pointless. Without progress it must stop, or the loop
replays the same undo for a whole round.

## `read_whole_item_state`

Reads an item state until **one complete** chunk is obtained.

Why "the host said the read succeeded" does not mean "it read everything": how much
`GetItemStateChunk` writes is decided by the caller's buffer. The host has two behaviours when it
does not fit: it returns `false` (the caller grows the buffer), or fills the prefix and **returns
true as usual**. The latter was the root cause of a take pitch conversion failure: a 200 KB item
chunk (thousands of `PITCHENV` points on a long clip, or the plugin state in a take FX) was
taken as "the chunk the host gave is broken", so every read and write failed at the parsing
stage and the user only saw "the conversion does nothing".

The criterion can only be **structure**: whether it parses into one complete `<ITEM>` block (see
`take_chunk`). A truncation necessarily leaves an unclosed block while a complete chunk always
closes; this is much more reliable than guessing another byte count, and it does not misjudge
when the host changes its writing style (one more self-closing leaf block).

Why both failures are retried: also treating `!ok` as "maybe too small" is the only choice that
does not depend on host documentation: when it really cannot be read the cost is a few extra
reads (the last still within budget), while misjudging it as "broken" would make a healthy item
permanently unwritable.

The host writes the chunk as a NUL-terminated C string; without a NUL this segment has no
boundary. The criterion is structure only, with no heuristic such as "spare room before the NUL
means complete": that would bet integrity on "the host never silently truncates", which is
exactly this fault. The scan is O(bytes), and reading a chunk already parses the whole thing;
item chunks are typically tens of KB and only **one** clip reaches the large take-FX case.

On failure the log keeps the shape, not just one sentence: "cannot be read" has three completely
different causes (host truncation, the host changed its writing style with one more block type,
the pointer already invalid), and they can only be told apart by "what was obtained". That log is
the only first-hand evidence at the next bug report. Rate-limited: one line per key.

## `HostClipTarget::split_take_for_right`

The right half's take after a split, resolved by "same ordinal + continuous source start".

Why the active take cannot simply be used: after `SplitMediaItem`, `GetActiveTake(right)` gives
the take **selected by the host**. A take FX can sit on a non-active take; then the old code
pointed the right half's write-back target at someone else's take, and the user saw "pitch /
direction landed on another take after the split".

Criterion: REAPER keeps the take **order** on both split items, so "this take's ordinal in the
original item" is the strongest identity evidence; the source start continuity (right = left +
displacement x playback rate) is the second check. Only when the ordinal and the continuity both
match is the write performed; otherwise it is refused (host undo still works), because "guessing
a take" means editing someone else's audio.

Source start continuity: the right SOFFS must equal "left SOFFS + displacement x playback
rate". The host computes this reading itself, so editing the wrong take will not match.

## `HostClipTarget` single-take fallback

When the host has no multi-take enumeration interface it falls back to the behaviour before the
change (take the active take). Why this degrades honestly instead of refusing: on a host without
`GetMediaItemNumTakes` the plugin cannot even see how many takes an item has, and a multi-take
take FX could not bind a correct result there anyway. Keeping the old behaviour limits the blast
radius of the change to hosts that really provide an enumeration interface.

## `HostClipTarget::can_write_direction`

Whether the host of this target can write back the take direction. Why it delegates to the host:
the capability bit is **host-level** (whether `Get/SetItemStateChunk` exist), not item-level; the
target is just "an object on this host".

## `HostClipTarget::write_capabilities`

The write capability bundle. Why it returns `Result` and not `unwrap`: `geometry` and `write`
are **two independent `Option`s** (`can_edit_clips` requires both, but there is more than one
construction / validation path). This runs inside the host process, and a panic takes the whole
DAW session with it; a missing capability is reported as an error.

## `HostClipTarget::set_take` whitelist

Why a take's `D_VOL` must be in the whitelist: take-level gain is a second knob independent of
the item level (`write-take:D_VOL` in `host_edit`). It was **not** in the list, so "take gain"
written to the host always ended with `unsupported host take field`, while the timeline's inline
edit sends exactly that key, so the user saw "snap back after editing".

Why `D_PITCH` has an upper bound: the pitch migration zeroes the host side, and zeroing is a
**write**. Without a bound a miscalculation (e.g. taking "cents" as semitones) could push a take
dozens of octaves away, and the user would hear noise without seeing a unit error. +/-240
semitones = +/-20 octaves is far above any musical use yet enough to catch an order-of-magnitude
error.

Same criterion as the item's `D_VOL`: negative gain is meaningless (inversion is take polarity,
not gain). Writing a negative number makes the host silently take its absolute value or reject
it; both are harder to debug than an explicit error.

## `HostClipTarget::item_state_chunk`

Reads the item's full state chunk (the original text must be obtained on the host thread before
writing structure back). Why it is on the target and not directly the host API: the item pointer
is frozen and verified (`verify` checks the GUID); going around it to fetch "the currently
selected item" chunk would write the wrong object.

## `HostClipTarget::set_item_state_chunk`

Hands the rewritten state chunk back to the host. It is paired with `item_state_chunk`: the
caller must read the original first and write only when it **really needs to change**, because
`SetItemStateChunk` makes the host rebuild this item (selection state and undo points are
affected).

It must be wrapped (reentrancy guard): `SetItemStateChunk` makes the host **rebuild** the item
and therefore synchronously calls back ARA region creation/destruction, a heavier reentry than
`UpdateItem`.

## `HostClipTarget::read_pitch_envelope`

Reads the take's pitch envelope. Why the envelope object is preferred: under take FX placement
the item to read is exactly the item carrying this plugin, and its item chunk holds the whole
plugin state (hundreds of KB in real projects). The envelope's own chunk has a few dozen points
and a few dozen bytes, and this reading still works when "the item chunk write-back is rejected
by the host".

## `HostClipTarget::write_pitch_envelope`

Replaces the take's pitch envelope with `points` as a whole (empty list = delete).

Three paths, ordered by "least disturbance to the host":

1. **The envelope object exists**: `SetEnvelopeStateChunk`. Measured on a real machine this path
   still succeeds under take FX (this plugin online, item chunk write-back rejected) and does not
   rebuild the item; under track FX it is also faster and safer (it does not rebuild other take
   FX on the same item along the way).
2. **No envelope**: borrow the host's own action to create one ([`super::host_action`]) then use
   path 1. Works for both placements and also does not rebuild the item.
3. **Action unavailable** (old host / trimmed export): go back to the byte-level item chunk path.
   This is the historical behaviour and the only creation that does not depend on host actions,
   so it must stay.

Why not "try the chunk first, create the envelope on failure" any more: under take FX that order
read a chunk of hundreds of KB every time, took one certain rejection (the host does not allow
rebuilding an item with an online ARA FX) and only then used the envelope, which the user saw as
a few seconds of stall plus a scary log. The failing path is now the last fallback.

Only the envelope changes: the envelope object already exists, so `SetEnvelopeStateChunk` is
enough and **no** `UpdateItem` is needed. The latter makes the host rebuild the item and call
back ARA synchronously, which is the main component of "the host stuck for 4 seconds" in a
52-write batch. With no envelope there is nothing to delete: not even the item chunk is read.

## `HostClipTarget::reversed_now`

The direction bit the host reports now (`PCM_Source_GetSectionInfo`). After writing, a
write-read-compare self-check must use it: the SECTION MODE values belong to the host, and the
repository has no second piece of evidence that could replace this measurement.

An unreadable direction bit is forward play, not an error: `PCM_Source_GetSectionInfo` returns
false for a take **without a SECTION/REVERSE wrapper**, the normal shape of "never reversed", the
same discipline as the geometry read side (`project_host_take_facts_locked` treats `None` as
forward). Treating it as an error would fail the whole take-FX action path at the first step
(reading `before`); the real-machine log "the host did not report the take direction" was
exactly that, while track FX goes through the chunk path without this pre-read, hence "track
works, take FX rejected".

The direction criterion matches the read side: the direction bit (if any) **or** a negative rate
(the other source of reverse in REAPER, see `HostClipGeometry::play_rate_signed`).

## `HostClipTarget::item_is_own`

Whether this item is **the one this instance hangs on** (necessarily so under take FX).

Why this is the criterion for "the item chunk cannot be written": real-machine evidence
(REAPER 7.85, see the module docs of [`super::take_env`]): for an item carrying an **online ARA
FX**, `SetItemStateChunk` rejects even a "write back as is". Under take FX placement the item
whose direction/envelope we want to change is exactly the one carrying this plugin; the
criterion comes from the placement cache (`placement().item()`), needs no further host trip, and
cannot mistake "another ARA instance's item" for its own.

It reads the cache: when `Unbound` (not evaluated yet) it returns `false`, so the historical path
writes the chunk first and, if really rejected, the caller still has the action fallback; the two
criteria together leave no gap.

## `HostClipTarget::apply_take_direction`

Switches this take's **play direction** to `reversed` by a host action (nothing happens when it
already is).

Why we do not write the structure ourselves: reverse has no setter; it is the
`<SOURCE SECTION MODE 3>` wrapper, and the chunk path is rejected by the host under take FX. The
host's `Item properties: Toggle take reverse` writes a structure byte-identical to our encoding
(compared on a real machine, see [`super::source_direction`]), so "borrow its action" and "write
the same structure" are equivalent.

Why compare first and then act: the action is a toggle; running it when the direction is already
right would flip back the reverse the user just set.

## `HostClipTarget::open_in_midi_editor`

Opens this item in the host's own MIDI editor. Why not "write back": this command does not touch
project data; it only takes the user to the host UI that can edit MPE / articulation / item-level
quantisation. So no undo block is needed and the timeline is not refreshed; after the host
change the regular inventory polling brings the new notes back.

## `HostClipTarget::take_pointer_by_guid`

Resolves another take's pointer on the **same item** by take GUID (for per-take write-back).

Why it is resolved at write time: `UiItem.takes` of the UI inventory only stores geometry, not
pointers, and take pointers may already have been rebuilt by the host between two inventory
refreshes. At write time every slot is enumerated and claimed by GUID, the same discipline as
`verify` for item/take ("equal GUID means the same object"). With no unique match it errors:
guessing the wrong take corrupts the project.

## `HostClipTarget::set_take_at`

Writes whitelisted numeric fields on **any take** (by pointer). The only difference from
[`Self::set_take`] is the target: that one is the bound take, this one serves per-take
write-back (the channel mode lands on the take the user clicked, not always on the active take).
The field whitelist is shared by both; the pointer is claimed by GUID on the spot by
[`Self::take_pointer_by_guid`] before use.

## `HostClipTarget::reversed_of`

Reads the direction bit of **any take** right now (for the per-take reverse self-check). Same
criterion as [`Self::reversed_now`]: direction bit (if any) or negative rate; an unreadable
direction bit is forward (the normal shape of "never reversed", not an error).

## `HostClipTarget::apply_direction_to`

Switches **any take**'s direction to `reversed` by a host action (nothing happens when it
already is). [`Self::apply_take_direction`] only acts on the bound take; per-take reverse targets
a sibling take, and the host action acts on the item's active take, so the entry first switches
`I_CURTAKE` to the target, runs, and switches back (the existing discipline of
[`super::host_action::NativeHost::run_item_action`]; pitch envelope creation uses the same path).

## `HostClipTarget::geometry_api`

Bundle of host geometry API readings (SOFFS/LENGTH/PLAYRATE/I_CHANMODE of sibling takes). Why
not `api()`: `api()` also requires the write API to exist, while **reads** of sibling takes work
on read-only hosts too and must not be blocked by the write capability gate.

## `HostClipTarget::can_write_take_fields`

Whether the host can write take fields (pre-check for per-take channel mode; same semantics as
`NativeHost::can_edit_clips`).

## `HostClipTarget::move_to_track`

The cross-track move changes the item's parent track, so the host's ARA graph changes with it
(callbacks inside the same call).

## `NativeHost::refresh_item`

Why this pair must sit inside the reentrancy guard: `UpdateItem` + `UpdateArrange` make the host
call back ARA **synchronously** (`beginEditing` / `endEditing`). The guard tells that callback
it is inside a host call, so it only marks dirty and queues, no longer waiting for the prepare
worker. The field 2 s `wait_idle_until` and the following `AppHangB1` were exactly this layer
missing.

## `NativeHost::update_item_only`

Refreshes a single item and does **not** touch the arrange view. Why it is split out:
`UpdateArrange` is a global redraw: it makes the host walk the timeline layout again and call
back every ARA instance synchronously. Calling it per item in a batch of N writes means N full
re-layouts; the right way is one `UpdateItem` per item and one `UpdateArrange` for the whole
batch.

## `NativeHost::update_arrange_once`

Only one arrange refresh (once per batch, after all `UpdateItem` calls).

## `midi_length_to_write`

What `D_LENGTH` should be after writing MIDI content; `None` = do not write.

Three criteria:

1. `content_sec` is the **source-domain** length while `D_LENGTH` is the **project-domain**
   playback length; they differ by the rate;
2. only grow, never shrink: length has **placement** semantics, a note edit must not change the
   clip width on the timeline;
3. no write when the value is unchanged: saves a host call and an undo entry.

Why a pure function: it is the single implementation of the invariant "an edit must not change
the width", so it can be unit tested without `HostClipTarget`; a fake host can never test "the
host refuses to shorten", only the criterion itself can be proven.

When the rate is unknown (NaN) or close to 0 do **not** write: dividing by it would blow the
length up to infinity, and "cannot read the rate" does not mean "the rate is 1".

### Test `E3`

Deleting all notes does not shorten the clip. Regression: the old code unconditionally wrote
`length_sec / rate`; when the content length degraded to 0 the item was squashed to 1 ms and
the user saw "the clip was deleted".

## Test: undo label sanitising

The undo label keeps only ASCII alphanumerics and a few separators and has a length cap. Why it
is pinned: it goes straight into the host's own undo stack (shown in the host UI). The label
comes from the frontend and could be any string; one with control characters or excessive length
would pollute the user's history.
