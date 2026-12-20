# workspace.rs

Source: `backend/hifishifter-plugin/src/editor/workspace.rs`

Workspace projection for the plugin editor: project edit authority is the union of the live ARA
document's renderer regions, while audio output stays isolated per renderer's original
assignment. This file builds the editor timeline from the document (`DocumentSession`) and the
host inventory: media identity of takes, fades, gains, folder parents, private parameter groups.

## `PENDING_MEDIA_TIMEOUT`

Why 2 seconds: a normal ARA re-claim (`begin_editing` ... `end_editing`) finishes within a few
hundred milliseconds; 2 s covers the reflow after a split / paste / active-take switch. If there
is still no source after that, continuing to show "waiting" would lie to the user, so it turns
into an `unavailable` with a reason that tells the user what to do.

Why `pub(crate)`: the application state (`pending` in `EditorSession::state`) must judge "still
pending" by the same rule. Counting only "clips lacking `source_path`" would let terminal states
(folder parent track / read failure / timeout) pin the state at "in progress" forever.

## `decorate_item_gain`

Contract: projects the host's **item gain** onto the item layer (`clip.clip_gain`) and the take
gain onto the take layer. It never writes `clip.gain` from the item gain and never writes
`takes[].gain` from it. The host already applied `D_VOL` on the item, so multiplying it again in
the plugin would apply the same knob twice; and writing the item value into the take projection
would let the next `sync_take_from_flat` overwrite the take layer with the item value, silently
losing the user's take volume.

Why `clip_gain` must be written here: it is the field the frontend reads (`timeline/clipGain.ts`,
canvas and knob alike). `clip.gain` is a `skip_serializing` DSP alias and does not leave the
process. Without this line the payload returns stale values after any `D_VOL` change: the knob
and waveform peak jump back, and the receipt never matches ("clip was edited in the host but
its ARA geometry has not caught up").

Why the take layer uses `g.take_gain`, not `g.item_gain`: `HostClipGeometry` carries both layers
(`item_gain` = item `D_VOL`, `take_gain` = this take's `D_VOL`). Substituting the item layer for
the take layer would make the take volume in the payload a copy of the item volume: edits the
user makes in the take property panel would not show, and the receipt would use it as an
expectation and report a guaranteed disagreement.

Why only the take the geometry describes: an item can have several takes with independent
`D_VOL`; `g` describes only the one bound to this instance (`g.take_id`). Take ids in the
payload carry a namespace prefix, so the take is claimed by **suffix**; if it cannot be found the
field is **not written**, rather than falling back to the item gain.

## `apply_take_media`

Safety floor: **no take carries `source_path` except the one authorized by ARA.** The inventory
is a display placeholder; PCM may only be obtained through ARA authorization
(`render/source.rs`), and non-active takes are not in this instance's ARA scope at all. The
authorized take is named by `authorized_take` (see `DocumentSession::authorized_takes`).

Why unconditional rebuild instead of "return early if unchanged": the earlier early-return
criterion was "active take id / take id list / `loop_enabled` all unchanged". That is an
**enumerating** criterion: the host can change things the criterion does not list, so the list
can never be complete. Rebuilding every time is the fix (see `sync_host_takes`).

Why only these fields: source window / rate / name / channel mode are host geometry supplied by
the inventory or the ARA mapping; only the family of identity fields "which file is this sample"
is added here (same principle as the grafting in `sync_host_takes`). Both paths (inventory
rebuild, render derivation) share it so the field set does not diverge again.

## `derive_split_media`

Why it exists: a host split does **not change the audio source**; both halves point at the same
file. The parent is already ARA-authorized, so the right half can show its waveform at once,
without waiting for the host to allocate a region for it. Without it, after a split the right
half stayed in a "waiting for REAPER to provide audio" placeholder (reported by users).

Why both paths must call it: the inventory path (`present_host_inventory`, through
`sync_host_takes`'s `inherited_media`) and the render path (`workspace_timeline_locked`) each
build their own timeline. Patching only the inventory leaves the UI correct but the **rendered
right half is still source-less silence** (the earlier plan said "both places" and only half was
done).

Why only the media identity is lent: source window / rate / name are the right half's own host
geometry; only the `source_path` family of fields is filled, the same principle as the grafting
in `sync_host_takes`: same `audio_source`, already inside the authorized scope. The parent may
itself lack audio (for example a quarantined reversed clip); then nothing is lent and the right
half is shown as "pending" as usual.

## `HostTakeMedia`

Why one struct: these four values answer the same question, "where are this item's samples and
are they authorized", and are used together only when rebuilding the take list. As four
positional parameters the call site would show a run of `Option<&_>` with no way to tell which is
which (two of them are both `Option<&str>`).

- `authorized_source`: only a fallback identity when the GUID does not match.
- `inherited_media`: the split right half has no region of its own, so `authorized_take` is
  `None`; but its source is the same file as the parent's and the parent is authorized, so it can
  borrow. This is **display** filling, not a new authorization.
- `pcm_media`: the identity of media this instance holds PCM for (a live region points at it and
  it is in `edit_sources`). Why this link is stronger than "keep last round": it can be
  **re-evaluated** every round. When a clip is rebuilt wholesale (`ara-region-*` upgraded to
  `ara-item-*`) "last round" no longer exists, but the region -> source -> PCM chain still does.
  This is exactly the broken chain behind "after reopening a project all clips wait for audio".

## `sync_host_takes`

Rebuilds the take list **every time**, with no incremental comparison. When an attribute it
covers (`channel_mode`, `reversed`, take name, source window, rate) changed, an incremental
comparison returned early and the UI stayed on the old value: the user-reported "changed the
channel mode, it flashes and changes back" (the optimistic update lit first, then the next
authoritative payload sent the old value). Enumeration can never be complete, so it now rebuilds
every time and **merges** plugin-owned fields the host does not report (MIDI notes, channel
decision profile, envelope, stretch markers) from the old take.

Why the authorized media must be moved onto the new takes: the rebuild creates takes from host
metadata, which by design carries no `source_path`; then `normalize_takes()` materialises the
active take onto the flat projection and `clip.source_path` is cleared, so every ARA-authorized
clip would turn into the hatched "waiting for host audio" placeholder (the waveform vanishes with
it). Authorized media is attached only to the take whose GUID equals the recorded one: when the
user switched the active take in REAPER and ARA has not re-claimed yet, the GUID does not match
and none is attached (better a placeholder than hanging the previous take's samples on the new
take).

Fallback: a take in the same item whose source file equals the one at grant time. When the user
switches the active take to another take of the **same file** (duplicate take, take switch), the
GUID changes but the content does not; the same file name proves "the same authorized PCM", so
the authorized media can safely be attached, otherwise a clip that does have audio would show a
placeholder. An empty path (unreadable) does not fall back.

Why merge by id instead of wholesale replacement: host metadata describes only **geometry and
media**; plugin-owned take content (MIDI notes, channel decision profile, envelope, stretch
markers, source channel count) is never reported by the host. Replacing wholesale would wipe it on
every inventory refresh. An index of old values by id is built first and merged field by field.

Rate comes from the single projection in `host::facts`: writing it here again would make two
writers maintain the same host fact. The loop source (item level) follows the kernel's
`loop_enabled` semantics, identical to REAPER's loop source: wrap modulo the **whole media**,
and the PCM the plugin materialises is the whole source.

MIDI snapshot: `or_else` now covers only one situation, "no host snapshot this round". The three
sources are (1) the host read it (even 0 notes) => use the host's; (2) the take is not MIDI
(switched to an audio take / the host has no MIDI extension) => keep the plugin's previous content;
(3) the host says MIDI but the **read failed** => also keep the previous round, but `degraded`
changes, so the inventory is republished and the UI can show "host MIDI read failed". Why "empty"
never reaches here: `read_midi_take` returns `Ok(Some(empty snapshot))` for an empty take, and empty
is a value. The old implementation squashed it to `None` and filled it from the previous round, so
after the user deleted all notes the canvas stayed at the pre-delete state.

Host instrument detection: with a VSTi present HFS preview defaults to off to avoid doubling.
Explicit user settings are overridden by `EditState.midi_previews` (applied afterwards).

Which take gets the media identity: the rules converge in `media_identity::choose_link` (single
entry, unit-testable):

- the host's observation matches the item (`granted`) -> attach to the take with the equal GUID;
- the split right half (`media.inherited_media`) -> attach to its own active take;
- **this instance holds PCM** (`media.pcm_media`) -> attach to the active take;
- all three absent -> keep the identity from the previous round;
- the host switched takes -> attach to none (better a placeholder than a wrong sample).

T-C1: "knowing which source it is" and "having samples this round" are separate: the former always
holds, the latter depends on `has_pcm`. LastKnown still falls back to pcm because it is "identity
without samples this round": samples come back the next time they are read, but a dropped identity
can never be recovered.

T22: **no record** is not **no authorization**. `authorized_takes` / `authorized_sources` are
"authorization facts observed at one moment", and they have a single writer (`remap_and_log`),
which requires `region_items` and `ui_tracks` to be ready at the same moment. When reopening a
project that condition often fails (the geometry cache is invalidated by the revision bump of
`clear_renderers`, `assignments` has not been resent, host item geometry is not stable yet), so the
tables are written **empty**. Treating "no record" as "unauthorized" here made every rebuilt take
carry no `source_path`, and `normalize_takes()` then cleared the flat projection too: **one
inventory round stripped the source of every clip**, which users saw as "after reopening the project
all clips are waiting for host audio". The identity is kept only when a source already exists
(clips that never had one still show a placeholder); both places are checked because the flat
projection (`clip.source_path`) is a product of `normalize_takes()` and the inventory refresh may
run before it, while the take list is the real storage.

Take gain is seeded from each take's own `D_VOL` into the take layer, sign-preserving, never copied
from the item layer again; `normalize_takes` no longer moves layers since v8, so this is not
rewritten by the legacy project migration. The per-take seeds are authoritative, so the active take
projection is materialised once more, otherwise `clip.gain` stays on the pre-normalize value and
payloads and receipts would use it as the take-layer expectation.

## `PresentedIds`

Document-level clip id (no namespace) -> this round's **presented** id (namespaced).

Why this layer must exist: `clip_ids` / `region_items` are **document** facts whose values look like
`ara-region-{key}` / `ara-item-{guid}`; the timeline `present_host_inventory` receives is the
**editor** timeline, in which every id was given a namespace prefix by
`EditorSession::rewrite_ids`. The only difference is the prefix, and this used to be scattered over
four places, wrong in three:

- `claimed_id` compared an unprefixed id against the prefixed timeline => never matched => **every
  round created an unprefixed duplicate clip**, and the `retain` let unprefixed ids through, so one
  host item was drawn as two clips (one with a waveform, one forever "waiting for host audio", the
  latter covering the former);
- `resolve_model_track` likewise, so the model identity of host tracks never resolved.

With the conversion converged into **one type**, mixing document ids and presented ids can no
longer be written.

## `present_document_clip`

Builds a presented clip with the assembler's **same** constructor and converts the id to the GUI
namespace. `present_host_inventory` receives a timeline that **already carries the namespace**,
while the assembler produces **document-domain** ids (`ara-item-{guid}` / host take GUID). The only
difference is the prefix, and the conversion must live in one place, otherwise "document id mixed
with presented id" scatters into hand-written string concatenations again (it already hurt twice:
`claimed_id` compared an unprefixed id with the prefixed timeline, so each round created a duplicate
clip). Cloning assembly products and constructing placeholders both must go through here.

## `adopt_assembled_media`

Assembly result -> editor placeholder: fills **only** the media identity, no geometry.

Why it exists: the fallback placeholder of `present_host_inventory` is **source-less by
construction** (it cannot get the region, so it cannot get the ARA source identity). But "draw the
placeholder first, assemble a sourced clip later" is the normal order after a paste/split: the
inventory sees the new item first, assembly produces its result at the next safe point. The old
implementation used the assembly result only when `timeline.clips` **could not find** the id, so
a placeholder already drawn was never upgraded; users saw "the new clip keeps showing 'waiting for
host to finish audio allocation' until the project is reopened".

Why only media identity: source window / direction / rate / name are host geometry (supplied by the
inventory); overwriting them with the assembly geometry would snap an item the user just dragged
back to its old position.

Why the take identity must match: the discipline of `authorized_takes` is "better a placeholder
than hanging the previous take's samples on the new take"; a wrong sample is **inaudible**, a
placeholder is visible. The same criterion is reused: if the active take does not match, nothing is
lent.

## `clip_has_midi_content`

Why judged by role and not by "has an audio source": a MIDI item **never** has an authorizable audio
source in the host (ARA authorizes PCM only for audio regions), so "missing `source_path`" is not
"pending" for it but its normal shape. It used to share the pending branch with audio placeholders,
so every MIDI item in the UI showed "waiting for host to finish audio allocation", while the host
would never give it audio.

## `ClipFadeFields`

The presentation fields the host geometry **can actually answer** this round. Why a field table
rather than a whole clip: it is a **sparse patch**. "The host gave no geometry this round" and "the
host says the fade is 0" have the same shape in the product (both 0) but opposite meanings. The old
implementation handed over a whole timeline, so "no answer" could only be read as "the answer is
0"; the field observed was all clips' fade envelopes flashing back to 0 length at once. As a field
table, "not in the table" means "no answer this round", which cannot be misread in the type.

`item_gain` (`Clip::clip_gain`, from the host item's `D_VOL`) is not a fade, but it comes from the
**same** host geometry reading; keeping it in the patch gives the GUI and render paths the same
value.

## `FadeProjection`

Product of one fade projection: **only clips covered by the host geometry are in it**. Why
`expected`: it makes "how many were covered this round" a readable number (see the reading in
`refresh_ui_geometry`). Without it the next field investigation could only describe the defect by
repeating "it flashed once".

## `apply_fade_projection`

Semantics are a patch, not a replacement: only clips present in `projection.clips` are rewritten;
clips not in it **keep their current value** (on the GUI path that is the host truth
`present_host_inventory` just wrote, on the render path the previous published value inherited by
assembly).

Why strip the prefix by `namespace` instead of concatenating strings: ids in the GUI timeline carry
the namespace (`ui-ara-item-{guid}`) while the identity table holds bare ids. A `format!` costs one
allocation per clip, and this path runs every 20 ms.

## `DocumentSession::present_private_groups` / `project_private_group_view`

Lock order is fixed at `edits` -> `host_owned` (see `host_folder_children`). Paths such as
`project_private_group_view` read `host_owned` while holding `edits`; acquiring in the reverse order
deadlocks.

Display trusts only the authority (third round): the atlas is a second edit representation, and
`compose_root_views` would **overwrite** the array already composed here, while edits of the
authority would be lost on that path (users saw "some curves disappear"). The single composition
entry is now `compose_param_view_with`.

## `DocumentSession::add_group_view_tracks`

Why not `unwrap`: this runs in the host-UI-thread inventory refresh, where a panic would take down
the whole DAW session (same discipline as the comments in `present_host_inventory`). `host.name` is
a string given by the host; if deserialisation fails it degrades to "skip this track" and the other
tracks present as usual.

## `DocumentSession::item_source_pairs`

item GUID -> the ARA audio source it plays (the **display-only** media identity edge).

Why the assembly spans take priority: `region_items` is the **geometry** conversion edge "region
key -> item GUID", and its only writer requires geometry cache, host change count, unique region
match and owner assignment to hold at the same time; on a fresh paste / drag / loop extension /
folder parent track it can lag a beat or be absent. `assembly_spans`, in contrast, are the clip id
-> region row index the assembler **has already computed**, the stable edge for "which source does
this item's audio come from".

Hanging the display identity on `region_items` alone would, in the seconds after a fresh paste,
leave `pcm_by_item` empty => the placeholder gets no media identity => the user sees "waiting for
the host to finish audio allocation" until the next reload.

Display only: this edge does not change PCM authorization; sample reads still go through
`edit_sources` / `source_states` (see `present_host_inventory`).

Lock order: the two assembly tables are cloned once and released at once, never held together with
`regions` / `region_items`, so no new edge is added to the lock graph (`regions -> region_items ->
...` is the existing order). The mapping side serves as fallback/supplement and also covers
ARA-only hosts (no item inventory, no spans). On conflict assembly wins: its data comes from "two
inputs of the same moment", while the mapping side may still be on the previous geometry generation.

## `DocumentSession::present_host_inventory`

Fallback placeholder must not be worse than the assembly result. The fallback of
`materialise_presented_clip` below is **source-less by construction** (it cannot get the region,
so it cannot get the ARA source identity). But "the assembler already produced a clip for this
item and that clip was filtered out by the workspace" is a different case: that product **has a
source**, it just did not enter this timeline (`workspace_timeline_locked` retains by `clip_ids`,
and before the region is attached `clip_ids` does not contain it). Covering a sourced product with
a source-less placeholder would translate "assembly failed" into a wait that is **always true**:
users see "waiting for the host to finish audio allocation" until the project is reopened.

Why try-lock: this function may be called from paths that **already hold the document timeline**,
where a blocking lock would deadlock on the spot. If the lock cannot be taken it falls back to the
original placeholder: that branch is **behaviour-neutral**, not an error. It uses the repository's
`try_lock_or_recover` rather than a bare `try_lock`: a poisoned lock must still be readable (see the
module docs of `hifishifter_plugin_core::sync`).

The media-total-duration index was removed entirely: it only served the "source window solving of
placeholder clips", and that solving moved into `hifishifter_kernel::editor::assembly::clip_for_item`
(the assembler fills each item's total media length from the region side before assembly, see
`DocumentSession::rebuild_timeline_locked`). The lesson of `try_lock` stays: any new code that takes
`timeline` here must use `try_lock` or not take it at all.

Authorization tables: `authorized_takes` (item GUID -> active take GUID at grant time, one per
item, since several regions claiming one item record the same GUID) and `authorized_sources`
(fallback identity: source path at grant time, used only when the take GUID does not match).

`pcm_by_item` (the `Pcm` link, see `media_identity`) is why this link is the break point of "after
reopening the project all clips wait for audio": the two tables above both come from **one host
observation**, whose only writer requires `region_items` and `ui_tracks` to be ready at the same
moment, which often fails on reopen, leaving the tables empty and rebuilt takes without
`source_path`. The audio, however, has been in `edit_sources` all along, and "which source does a
live region point at" is a **document-level** fact (`regions` is written by `addPlaybackRegion`,
independent of host geometry).

`media_by_item`: this round's media facts, **this round's PCM first, history second** (grow-only).
Why two layers instead of reading only `edit_sources`: when the host withdraws sample access the
`edit_sources` entry is kept, but in a **new document** it is empty; and "we know which ARA source
this item uses" is an existing document-level fact that must not disappear with the samples.

T-S2-1, the single document id -> presented id conversion point: the `timeline` here is the
**editor** timeline (ids carry the namespace) while `clip_ids` are **document** facts (no
namespace). After taking one snapshot the lock is released at once and every later comparison uses
it; mixing the two is the root cause of "one item drawn as two clips" (see `PresentedIds`).

Why return as a whole for an empty inventory instead of just skipping the two `retain`s: both the
`present` and `owned` sets derive from **this** host inventory, so with an empty inventory the
conditions of the two `retain`s below are always false ("delete if not in `present`" meets an empty
set = delete nothing). What really decides "which clips are visible" on an ARA-only host is the
`retain` of `workspace_timeline_locked` (filtering by assigned region key), not here. Returning here
is therefore **correct**, but it is the **only** place where "visibility is decided elsewhere"
lands; read it before changing visibility semantics.

## `DocumentSession::decorate_host_media_locked`

Per-clip host media state, a language-neutral category (the frontend catalog localizes the text).
It replaces a single "no `source_path`" boolean that conflated four situations: pending after a
split/trim, normal for a non-active take, a folder parent that never gets audio, and authorization
lost after the host switched take. All four said "waiting for REAPER to provide audio", so "I just
split a clip" looked like "the plugin is broken". The category stays in the backend (same rule as
`host_audio`); the frontend keeps the last known value for unknown categories.

Decision order and why:

- MIDI items get `midi_ready`, not `ready`: `ready` means audio PCM can be fetched, and a MIDI item
  never has PCM, so reporting `ready` would make per-clip waveform fetch ask for a source that does
  not exist and hide "7 of 8 have no audio" behind `media ready=8`.
- `source_read_failed` and `source_revoked` require `claimed`: the source tables hold facts about
  **other items on the same source**; an unclaimed item has no source of its own.
- "Temporarily revoked" (T8) must stay apart from "region still allocating": the remedies are
  opposite (wait a tick, vs. edit in the host so the observer reruns).
- "No region claims it" ranks after folder parent and before take switch (a take switch only exists
  for claimed items). A REAPER session with 52 items once reported two out-of-range-region items as
  `unavailable/source_revoked` while the truth was "no region claims it".
- `take_switched` stays terminal because it is **provable** (authorized take GUID differs from the
  host's current one), not a timer product.
- B4: the old implementation waited 2 s and then declared `unavailable:unclaimed` /
  `awaiting_region`, but those codes only meant "not seen this round". Whenever the display-side
  identity chain broke once, every clip got a terminal state asserting a wrong cause. Now the state
  stays `pending` and `wait_seconds` is emitted as a reading.
- The second pass (H2) covers hosts without a native extension (Cubase / Nuendo / Studio One),
  where `ui_tracks` is never filled. Waiting has no upper bound, so `pending_since` times per clip
  id. The outer `pending_since` guard is reused: locking it again self-deadlocks (a first version
  hung the whole test suite on `undo_group_diagnostic`). Lock order: copy `regions` out before
  locking `source_failures`.
- `pending_since` TTL is 20 s (10x `PENDING_MEDIA_TIMEOUT`): GUIDs that left the inventory never
  enter `seen` and would leak for the document lifetime. Entries still in the payload must keep
  their start, otherwise state flips between `pending` and `unavailable` every 20 s.
- The `[hfs] media ...` line prints counts when they change, and lists only non-ready clips. It is
  emitted at Warn through the limiter (same key, one line per 10 s) because it is the first scene
  of "pasted clips keep waiting for host audio".

## `DocumentSession::media_in_flight_items`

Why not just count "clips lacking `source_path`": the three `unavailable` causes (folder parent,
sample read failure, timeout without claim) are **terminal**. Counting them would keep the app state
pinned at pending, a spinner that never ends (the defect of `inventory_pending` in
`EditorSession::state`).

## `DocumentSession::decorate_host_audio`

- The editor instance's reading is used because the GUI hangs on it; it is picked as the
  "non-playback instance" rather than `is_editor_only()`, which also requires a playback instance on
  the document. Cubase's single-instance shape (roles `[editor, view]`) would otherwise lose the
  reading exactly where it is most needed.
- Document identity must be compared: after a reopen, old and new documents may each have a
  renderer; picking any instance would read another document's `Ready`.
- T10: renderers exist but none serves this document => a terminal, actionable reading. Silence
  here left users with "no error, but clips keep waiting".
- On ARA-only hosts `refresh_ui_inventory` returns early and resets `host_audio` to `Ready`
  (waiting 0), contradicting the spinner (`EditorSession::state` uses another ARA reading). The
  reading is raised with the same in-flight count, only when the host says `Ready`, so real host
  categories such as `FolderParentWithoutRegions` are not overwritten.
- Three tiers: "host has not delivered regions" vs. "regions exist, sample access not open" differ
  in what the user can do; read failure is terminal; "plugin rejected the region" looks like
  waiting but never arrives (reporting `awaiting_regions` would make the user wait forever). The
  rejection only shows when no region was received (`regions_assigned == 0`).
- Restore failure is separate: the audio path works, parameters/curves are lost. T-D6:
  `restore_failed` is a historic reading, so it only counts while an unmerged payload is still held.
- "Skipped" is not "not shown": with a host inventory the assembler yields one clip per item (I-2),
  so a skipped region's item is still visible (worst case a silent or zero-length clip). A banner
  once claimed "2 clips could not be mapped and are not shown" while they were shown. Only on
  ARA-only backends does a skipped region have no substitute.
- `age_ms` makes a stalled reading visible: the frontend turns the banner into "reading not updated
  for N s" after 2 s, which is the plugin stalling, not the host being slow.

## `DocumentSession::project_host_take_facts_locked`

ARA has no direction bit, loop source or channel mode (see `ara::mapping::LOST_FIELDS`); without
seeding, the UI shows "reversed, handled by REAPER" while the render synthesises forward.
Items are keyed by GUID (clip id `ara-item-{guid}`, one-to-one with `ui_tracks` items; works for
items without region). The reversed mirror restore: ARA reports region times in already-mirrored
coordinates (measured on a real host): the `D_STARTOFFS` of a reversed take is
`source length - forward start - span`, while the kernel's reversed consume window wants the
forward window end; using ARA's range directly makes the kernel mirror twice. The solve is shared
in `hifishifter_kernel::take_geometry` so it is bit-identical with the standalone `.rpp` import,
and is idempotent (it never reads the clip's current window). An older second path (cutting the
right half out of the left window) was removed: real logs showed `derived` and `host` differ only
at the start, i.e. the host readings are self-consistent and only our mirror convention differed.
A runtime residual reading (read -> write -> read) pins the mirror axis convention. The window is
written only to the active take: other takes may have different source windows.

Total media duration comes from ARA `AudioSource.durationSeconds` (set at mapping time), because
`clip.duration_sec` / `duration_frames` / `source_sample_rate` are only written once PCM is
authorized and right after a split neither half has its own region; with those empty the restore
returns `None`, the host mirrored coordinates stay and the kernel mirrors again (offset after
splitting an item that contains a reversed take). Two indexes (by item GUID and by source
persistent id) are needed because the GUID only appears on clip ids after the region is claimed.

## `host_item_guid`

Two clip id shapes exist: the render timeline (`document.timeline`) uses `ara-item-{guid}` and the
editor timeline carries the GUI namespace prefix `hfs-ui-{pid}-{n}-ara-item-{guid}` (see
`EditorSession::rewrite_ids`). A prefix-only match silently does nothing on the editor path, one of
the root causes of "reversed window is mirrored in the UI while the sound is right".

## `HostIdentity`

"One host item drawn as two clips" happened because two clips had **unequal** ids yet pointed at
the same item: the mapping layer's `ara-region-{key}` and the inventory's `ara-item-{guid}`, linked by
`region_items`. Identity must therefore be resolved; `Item` is stable across sessions and `Region`
only within this one, so they cannot share one string space.

## `DocumentSession::workspace_timeline_locked`

- The render side needs the same one-clip-per-id merge as the GUI: two regions claiming one item
  map both keys to one id, and the `retain` would keep two clips, rendering the same material twice
  (+6 dB while showing one clip). The sourced clip is kept.
- A missing track identity used to be fatal (one clip pointing at a missing track made the whole
  workspace timeline fail), but that is the normal state of MIDI items (no ARA region; the assembler
  fills their track rows). It is now a per-clip defence.
- Dropping a track is user-visible data loss ("my clip vanished"), hence a rate-limited Warn;
  "the old track only disappeared at the second split" was part of a user report.

## `DocumentSession::workspace_scope_locked`

T1: the result is the union of all owners of the document, so the document-level
`sequence_regions` may fill in "this instance was not yet told its assignment". It does not use the
per-instance `assigned_regions()`: whole-batch `resolve` failing on one stale key emptied the
workspace and `ensure_loaded` failed as a whole, so the UI fell back to inventory placeholders only
("all clips waiting for host audio"). The fallback log is rate limited because it sits on the
refresh path: with 52 real instances it fired nearly 1000 times per second and would flush the 8 MiB
rotation quota in seconds; the text is only built after output is confirmed.

## `DocumentSession::present_host_inventory` (details)

- T12: a host track's id is only a hint (`ui_tracks[guid].id` is last round's relabel result; a stale
  id made the old implementation create a new track and move **all clips** onto it: "the old track
  is empty, the new one has everything"). Resolve first, use second; a nested `fn` is used because a
  closure would hold an immutable borrow of `timeline`.
- One model track belongs to at most one host track per round ("two tracks folded into one with three
  clips" was this invariant breaking). A host track whose own id equals the hit claims it before
  iteration order, since `ui_tracks` is a GUID-sorted `BTreeMap` and the parameter root hangs on
  the id. Sibling tracks in one folder legitimately share a parameter root. On contention it is
  better to add an **empty** row than to merge two host tracks.
- `ara-sequence-*` (region-side track identity) and `host-track-{guid}` are two names for one host
  entity; an alias track without clips is dropped. A field case produced an empty track that
  `selected_track_id` (`tracks.first()`) then selected, sending every parameter/waveform request to a
  track without PCM.
- Dropped-alias logging is not rate limited: the limiter passes only Warn/Error, and this Info line
  is the only explanation for a missing track; `!is_empty()` is a natural gate.
- `known` is advanced to the current inventory rather than unioned, otherwise a track that once left
  a folder would be pruned every round even if it still has ARA clips.
- T8/R4: survival is judged by **entity**, with a two-round grace period for host-identified clips
  (the inventory lags deletion; undo brings them back). Older rules keyed on id prefixes dropped clips
  during identity upgrades ("all clips of the old track vanished, the new track healthy"), and judging
  by region alone left "ghost" clips that no longer exist in the host.
- Fade curvature is split by axis (host version dependent); applying the old axis unconditionally
  overwrote the freshly projected new axis (observed on 7.81: new axis 0.5 read back as 0 on the old
  axis), i.e. "drag the curvature, the slider jumps back".
- An empty take name never overwrites an ARA-provided name (`GetTakeName` may return an empty string).
- `playback_rate` is part of the line layout key: omitting it makes item stretching invisible
  inside the plugin (the layout key is unchanged, so lines are not reassembled and the render F0
  mapping keeps the old rate).
- The `[ara] item map` reading lives only in `DocumentSession::rebuild_timeline_locked`; two emitters
  would suppress each other through the shared limiter key `ara.item-map`.
