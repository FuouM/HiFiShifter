# mod.rs

Source: `backend/hifishifter-plugin/src/host/reaper/mod.rs`

The native host adapter (`NativeHost`) checked against the official REAPER SDK. It reads the real
position of the owning project only on the original UI/model thread. The ABI follows the pinned
`reaper-sdk` commit named in the file header (`sdk/reaper_vst3_interfaces.h`,
`reaper_plugin_functions.h`); the adapter is hand-written and is not an SDK file.

## `NativeHost` fields

### `item_track`

Under take FX "my track" can only be taken along take -> item -> track, and that edge is the sole
source of manifest scope and the track target. The `write` bundle is complete only when writing is
possible, so the read path must not be dragged down with the write capability.

### `undo_entry_times`

REAPER's `Undo_GetEntryDesc` gives only a label, no time. `project_history` once hard-coded `atMs`
to 0, so the frontend `new Date(0)` showed 1970. After `Undo_EndBlock2` the adapter records the
`Undo_GetCurEntry` index with the wall-clock time for the history panel. Keying by index is safe:
REAPER's undo stack only appends at the tail and truncates at the rollback point; recording a new
entry first drops all older records with a greater index, so the renumbering after "the user rolls
back and edits again" leaves no misplaced time. Host-own entries (not created by this plugin) have no
time and read as `null`.

### `undo_ends`

A queue because in-place blocking marshal would deadlock when the `Drop` runs on a lock the host
thread is waiting for (see `HostUndoBlock::drop`). [`NativeHost::drain_undo_ends`] drains it on the
host thread.

### `undo_cursor`

When `setState` arrives, "the host replays the undo stack" and "the host delivers the same state
again" have the same shape: neither enters the editing session and neither goes through the plugin's
own undo button. The only provable difference is the cursor direction (a replay lowers it, a
redelivery leaves it), so the criterion compares two readings and the previous one must be kept.

### `bypass_note`

Written by the reading point (`fx_bypass_state`) and read by the log point
(`roles::refresh_host_bypass_cache`) with only one function return in between; putting it into a
shared state machine would add a cross-thread channel. It is read once when the verdict changes and
nobody touches it in steady state.

### `kicked_peaks`

"Exactly one `[import] peaks` line per import" is a readable contract; a repeated request for the same
item (retry, second receipt) is harmless but turns the contract into noise. The capacity is small, see
`KICKED_PEAKS_MEMORY`. That constant only guards against "one import requested twice", not session
wide dedup: an import is a user gesture and the latest 16 cover any retry. A larger memory would grow
without bound in long sessions for the sole purpose of de-duplicating log lines.

### `auto_fade_intent`

REAPER's `D_FADEINLEN_AUTO` / `D_FADEOUTLEN_AUTO` are the **same slot**: the value the plugin writes
and the value REAPER writes itself from the project-level auto-crossfade land in the same place.
Without remembering "what I wrote last", a read-back cannot tell "the user changed it" from "REAPER
decided again" and would take the latter as true: the cause of "after switching off auto crossfade the
envelope flickers first". It is not persisted: on a cold load the plugin has no write record and the
host value is the true project state (seed, do not override); once something was written this
session, the plugin is authoritative.

### `action_ids`

Resolving once enumerates thousands of actions (one host call each), while "create a take pitch
envelope" is a one-click path that should not scan the action table every time. The table is static
inside a process.

## Constants and entry bundles

### `PluginRegister`

Only the `"timer"` capability is used: it runs a callback on the host **main thread** at about 30 Hz,
which is exactly the executor the `host::marshal` pump needs (see `host_timer`).

### `HOST_UNREACHABLE_BACKOFF_MS`

1 second: short enough to retry at once when the host recovers, long enough for a dozen calls of a
whole UI tick to fail fast, so the UI does not hang for two and a half seconds because of one busy
host moment.

### `TakeDirectionApi`

The two functions are the sufficient condition for "can read the reverse bit"; missing one makes the
whole bundle unusable. Keeping them apart from enumeration lets "can list takes" and "can read
direction" degrade independently instead of vanishing together.

`filename` (`GetMediaSourceFileName`): the media grafting of `sync_host_takes` once recognized only
equal take GUIDs. When the user switches the active take in REAPER to another take of the **same
file** (duplicate take, switch take), the new take's GUID disagrees with the authorization record, no
media is found and a placeholder shows even though audio exists. An identical file name proves "the
same authorized PCM" and may safely be grafted. When absent the fallback is unavailable
(independent degradation from direction reading) and the rule is "better not attach".

`length` (`GetMediaSourceLength`): the total source length in seconds. The manifest layer must get it
itself: the kernel needs it for two things and the manifest layer could only borrow from ARA before:

- the **mirror axis** of reversed takes (`take_axis_sec`): when it cannot be borrowed, host mirror
  coordinates are kept and a reversed clip cannot render;
- the **wrap period** of looped sources: when it cannot be borrowed, the period degrades to the clip's
  own length, i.e. no looping at all and the second half goes silent (seen on a real host,
  `ara.loop-period-unknown`).

The ARA reading requires that a region has already claimed the item, while "the host moved the item
out of the region's geometric range" is normal (the instant of dragging). The host's own reading has
no such precondition.

### `TakeDirectionFacts`

The three out parameters come from one call and all describe which section of the source the take
consumes and in which direction. Reading them apart would repeat host calls; discarding them apart
(only `reversed` was kept) wastes `offset`/`length`, which are exactly the input the shared solve
(`hifishifter_kernel::take_geometry`) needs to determine the mirror axis.

### `TakeEnumApi`

Optional because old hosts or trimmed exports may lack the two functions. When absent it falls back
to "only the active take", identical to before the change; an optional enhancement must not make the
whole manifest unreadable.

### `app_version`

The fade axis needs only the `fade_axes_v2` boolean, but diagnostic bundles need the raw string: "which
version are you on" is the first question when a user reports a problem.

## `NativeHost` methods

### `ensure_host_timer`

`acquire` is called only once in `from_context`; on failure only a WARN line remains. The consequence
of "tick not mounted" is that every host call waits 250 ms in vain before the breaker trips: a
cursor that does not follow, a manifest that does not refresh, all look like this. The view timer is
the only tick that still runs, so it retries every 5 seconds.

It first checks whether someone else mounted the tick: it is process-wide, another instance may have
mounted it already. We then only need to know "the pump runs" and must not hold a reference of our own
(drop would otherwise remove their tick, see the return value contract of `host_timer::acquire`).

### `bound_thread`

Public because `component_set_active` must decide on another thread whether to rebuild the adapter
with the same host interface; without this reading it could only guess.

### `fade_axes_v2`

"Can fade shape be edited" depends on it: the old axes write `C_FADE*SHAPE`, the new axes determine
the shape by two continuous parameters. The frontend decides from it whether to show preset buttons
or continuous sliders. `None` means the version string was unreadable, so read-only.

### `capabilities`

The capability bits derive from the existing predicates (`can_edit_clips` / `can_split_clips` / ...)
instead of listing the `Option`s again. Those predicates are already the single source of "usable",
read by both the frontend and the command dispatch; this only translates the same criteria into the
host-neutral `HostCapabilities` and avoids a second copy that would drift.

### `capabilities_for`

Capability bits must be derived by placement. They once looked only at "is this API family present",
so under take FX the frontend still showed the import / track creation / clipboard entries, although
their **target objects** (this track, a new track, an item copy) do not exist for a take FX instance:
an imported item does not belong to the instance's ARA content, and a clipboard copy would also copy
the whole `<TAKEFX>` block (the host would create a second instance on the target item). Showing an
entry that is bound to fail is worse than hiding it: the user thinks the plugin is broken.

Take pitch is **not** turned off: measured on a real host, take pitch acts at source level, before the
take FX, does not transpose the take FX output again and does not stack onto the plugin's own
rendering. So "convert to take envelope" has the same semantics at both positions (copy only, no
compensation); turning it off would cut a feature that is correct.

`capture` is always false because REAPER uses the native extension + ARA with material authorized per
region; Capture is the alternative when the host gives no clip geometry, the two never hold together,
and `true` would show a recording entry on REAPER whose recorded material fights the regions ARA
already provides.

`vs_clipboard` reports params-only because the parser lives in `hifishifter-clipboard` and parameter
line paste is fully usable in the plugin, while "paste a whole VS project" needs track creation, item
creation and media import, which is not implemented plugin-side. Reporting full would send users
into a project entry that must fail; capability bits must tell the truth.

`midi_write` does not exclude take FX: the target of a MIDI write-back is the **bound take** and the
`parent(2)` of a take FX is that very take, the normal path. Excluding take FX once marked the most
common ARA insertion position of REAPER read-only: a plugin installed on a take FX could never edit
the MIDI clip.

### `fx_bypass_state`

`TrackFX_*` and `GetMediaTrackInfo_Value` accept only the host's own thread; a call from another
thread is marshaled and waits in place, the same rule as other host queries.

"Not found" reports `Unknown` because "this track holds no FX of this plugin" may be a renamed
display name or an instance that is not on a track at all (Capture form); asserting "you bypassed
it" to the user in both cases would silence an instance that should sound.

Lazy evaluation: bypass sampling is the **highest-frequency** path (100 ms), while placement is
normally evaluated by bind/manifest refresh. A window may sit between them where the user just cut
the FX from a track onto a take, the cache is stale and the other chain would be read. Lazy
evaluation closes that window: probe once if never evaluated, then use the cache.

Re-fetching the direct parent of each chain: the cache holds the pointer of evaluation time while the
host may have deleted the item/take. Both selectors are "strong identities" (the direct parent of a
track FX is the track, of a take FX the take), so the re-fetched object is the **same** as the cached
one but certainly alive (if it cannot be fetched fall back to the cached value, which mostly reads
`Unknown` after `ValidatePtr2` and never reads the other chain). "Not found" must not fall back to
the track chain: that would be "reading someone else's switch".

### `record_bypass_reading`

Two consequences of a wrong bypass gate (silence / wasted CPU) both show in the log as a differing
verdict line only. Identical verdicts with different facts (for example `gate=unknown` versus
`gate=open`) are exactly the fork when debugging; the whole evidence of the take FX silence was
"whole-chain switch read as 0".

### `from_context`

`platform_iid` rather than `uid_guid`: `queryInterface` compares IIDs byte for byte, while the VST3
`INLINE_UID` expands by `COM_COMPATIBLE` to two layouts: COM/GUID on Windows, per-word big endian on
Linux / macOS (see `platform_iid` in `vst3.rs`). A hard-coded COM layout never hit on Linux, with the
symptom "the plugin loads but ARA never gets the item".

The other layout is tried too because forwarding layers (Wine / CrossOver / wrapper processes) may
compare IIDs their own way. Such hosts are rare, but "silently works" is as hard to investigate as
"silently does not"; a hit logs one line so it becomes a readable fact.

`PCM_Source_BuildPeaks` is an **enhancement**: without it import still works, only the waveform waits
until the host feels like it (see `media::HostTrackTarget::kick_peaks`). It must be fetched on its own
before the `match`, otherwise the `?` in `lookup!` would escalate "one optional entry missing" into
"the whole media API unavailable". The three take-side extras are enhancements for the same reason:
without any of them import still works and only the take-side self-check is lost.

The folder entries deliberately do **not** reuse `media::NewTrackApi`'s CountTracks/GetTrack: that
bundle is complete only when "creating tracks is allowed", and coupling read-only manifest reading to
it would let the read-only capability vanish with the write capability.

FX bypass readings need all four per chain, and the take side is independently optional: the
`TakeFX_*` family entered hosts later, so without it take-chain instances are always `Unknown`
(render as before); binding it to the track side would stop an old host from reading even track FX
bypass. The take side needs only four: the whole-chain switch is not in that family (a take has no
`I_FXEN` counterpart, see `fx_state`); reading one parameter less that does not exist removes one
chance for "the host returns 0, we take it as true", which is exactly where the take FX silence came
from.

The tick is mounted here because `from_context` is called only on the host model/UI thread
(`setActive` / initialization), and the registration of `plugin_register` itself requires the host
thread.

### `native_api`

Entries are looked up on demand, not all at once in `from_context`: they serve only the cold
"structural write-back" paths (create a take envelope, flip direction, read an envelope). Putting
them into the large startup `match` would let "one optional entry missing" decide whether the whole
adapter can be built; here a miss fails only that one path.

### `model_auto_fades`

The Debug level is deliberate: the log line hits on the frame where the host wrote and we have not
yet, so it is a reading and not a fault. The key carries the item so that the drift of one item cannot
swallow the reading of another.

### `forget_auto_fade_intents`

They must be cleared because `model_auto_fades` returns the cached value as soon as the map has the
item and never looks at the host reading. A host undo restores `D_FADE*LEN_AUTO` but nobody cleared
the cache, so the model kept using the last written value (often 0) and the effective fade-in fell
back to the manual value (the user saw "after undo the fade-in length goes back to step 1"). After
clearing, the read-back takes the cold-load branch and seeds from the current host value, which is the
authority after a host undo.

### `on_host`

Entries are written as `if !on_host_thread() { return self.on_host(|| self.f(...))? }` rather than
putting `on_host` into every `unsafe` call: the host API needs a thread switch only at the
**outermost** level, inner calls are already on the host thread and `on_host` simply runs them inline
without queueing. The refactoring surface becomes "three lines per entry" instead of "one
orchestration per API call". No constraint beyond `Send` is needed (see `host::marshal::scoped`): the
caller blocks until return, so everything the closure borrows (`&self`, `&authorized`, arguments)
cannot be accessed concurrently by the caller during the whole execution.

Why a circuit breaker: when the host thread does not pick up tasks, every entry waits 250 ms in vain.
One editor refresh needs a dozen host calls, so without the breaker each tick hangs for two and a half
seconds and the UI freezes. The breaker remembers "no one came just now" and fails directly for a short
window; once the host pumps again and the window has passed it retries automatically.

One dedicated log line is written because the error returns to the frontend as a command failure
(`[cmd] ... failed: host thread did not pick ...`), but it really describes that **the host is not
pumping**: that thread is stuck somewhere (possibly in ourselves). A reading with `pending` and `kind`
makes "who waits for whom" readable on the spot instead of waiting for the next on-site post-mortem.

### `take_direction_facts`

No error is raised because direction is only extra information of the render input. Failing a whole
manifest because the direction of one take cannot be read turns an optional enhancement into a hard
dependency, the same principle as folder expansion.

When unreadable the take is treated as forward: the official header gives
`PCM_Source_GetSectionInfo(..., bool* revOut)` with the **direct** direction bit ("If a
section/reverse block, retrieves offset/len/reverse. return true if success"). Returning false means
"not a section/reverse block" and is treated as forward, the same rule as `loop_enabled`: an
unreadable value does not block rendering and does not create a hint the user cannot act on.

`offset`/`length` are kept too: they used to be declared, handed to the host and then dropped, yet
they are the take's addressable source range, the input the shared solve needs to determine the
mirror axis. An invalid length (non-finite or <= 0) is treated as "no section": do not guess, do not
fill a default.

### `take_source_file_name`

The buffer is 32 KiB and truncation counts as failure: `GetMediaSourceFileName` does not report the
required length and **silently truncates** when the buffer is short. A truncated path would become a
fallback identity that looks legal but points elsewhere, worse than none: it could graft another
media. So the buffer is sized for the Windows extended path limit (32767 wide characters, up to about
128 KiB in UTF-8); if no NUL terminator is found it **returns `None`** so the caller falls back to the
GUID identity instead of using a truncated path.

### `geometry_for_midi_take`

Why a separate path: the strict audio criteria (`D_PLAYRATE` non-zero, all geometry finite,
`SECTION`/PPQ bounds consistent, ...) do not hold for a MIDI take: it has no audio source, an empty
take's `D_LENGTH` may be 0, and some host versions report `D_PLAYRATE` as 0. The old implementation
let those fields go through `?`, so **one field of one MIDI item** could make a whole track (even the
whole owner) disappear from the manifest; the user saw "the audio items on the same track are gone
too". Only fields a MIDI item really owns are read and the rest get neutral values; a field with poor
readability must not make the item nonexistent, so `Err` is never returned.

### `geometry_for_take`

Why the sign of the rate is kept: a negative rate is **one of two sources** of reverse in the host (the
other is the reverse bit of `SECTION` `MODE` / the direction bit of `PCM_Source_GetSectionInfo`). The
stand-alone app's criterion is `play_rate < 0 || section_mode_reversed`; the plugin once dropped the
sign with `.abs()` and recognized only the direction bit, so a take that expresses reverse by negative
rate alone was **silently rendered forward**: wrong audio. The magnitude is still kept separately
(`playback_rate`) for consumers independent of direction (window width, cache keys). Zero and
non-finite values are rejected: rejecting `<= 0` outright would make the **whole item disappear from
the manifest**, worse than recognizing it as reverse.

A looped source is an **item** property (same origin as the RPP `LOOP` line), not a take property; it
is read with `iv` (item value) instead of `tv` (take value), the correct field on the same object.
Direction takes the union of two sources: the host direction bit **or** a negative rate, aligned item
by item with the stand-alone app's `play_rate < 0 || section_mode > 0`.

## `NEW_FADE_AXES_SINCE`

The official header `sdk/reaper_plugin_functions.h` (value-key notes of `GetMediaItemInfo_Value`)
marks the two axis sets as **complementary ranges**:

```text
D_FADEINDIR      : ... (v7.80 and earlier)
D_FADEINDIR_NEW  : ... (v7.81 and later)
D_FADEINDIR2_NEW : ... (v7.81 and later)
C_FADEINSHAPE    : ... (v7.80 and earlier, FADEINDIR_NEW/FADEINDIR2_NEW
                           determine shape in v7.81 and later)
```

So `(7, 81)` is an officially documented range boundary, not "a version we tested". The pin is in
`REAPER-SDK-NOTICE.md` in the same directory.

## `new_fade_axes`

The version number is used and not a read value because `GetMediaItemInfo_Value` returns `0.0` for an
unknown key, while a linear fade (curvature = 0, S = 0) is also legitimately `0.0`; read-only, "key not
supported" cannot be told from "key supported with a zero value". So the version is the only usable
discriminator; when unreadable it returns `None` (the upper layer stays read-only and does not guess).
Integer components are compared so that 7.100 is not misjudged as 7.10 by floating point.
