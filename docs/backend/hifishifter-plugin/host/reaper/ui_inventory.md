# ui_inventory.rs

Source: `backend/hifishifter-plugin/src/host/reaper/ui_inventory.rs`

The host GUI inventory is kept apart from ARA playback assignment. It enumerates the FX's real
parent track (and, when that is a folder, all of its descendant tracks); muted items and empty
tracks do not disappear.

## `MAX_TAKES`

An upper bound on takes per item. REAPER stays far below it; the bound only keeps a malformed
or racing `GetMediaItemNumTakes` value out of the enumeration loop. It is `pub(super)`: the
per-take write-back (`write.rs` claims take pointers by GUID) uses the same budget.

## `UiTake` reverse flag

The direction reported by the host. When it cannot be read it is `false` (**play forward**).

Why not a three-state value any more: direction is a pure render input, not a state needing a
user decision. An unreadable value renders forward, the same discipline as `loop_enabled` (see
the same-named comment in `geometry.rs`). Projecting "unreadable" into a user-facing hint used
to make users responsible for an **unactionable** internal reading.

## `UiTake::midi`

Read-only snapshot of the MIDI take; `None` = audio take / host without a MIDI API / this read
failed.

Why there is no separate `midi_hash`: the snapshot already has **two** hashes (canonical hash
and host token), and copying one onto `UiTake` would be a third source of truth, while those
two were exactly the ones previously mixed up. Comparisons derive from the snapshot (see
`UiTake::midi_content` / `UiTake::midi_token`).

## `UiTake::is_midi`

Whether the host reports this take as a MIDI take. Why it is separate from `midi`: an empty
MIDI take's snapshot is `Some` (0 notes is still MIDI), but when "the host MIDI API is
unavailable" both are `None`. This boolean lets downstream tell "this is MIDI, just empty"
from "this is audio".

## `UiTake::degraded`

Reason for a degraded host read; `Some` = some field of this take could not be read.

Why not `Err`: a field problem of one take must not make the other items on the same track
vanish (see `read_take`). The degraded entry stays in the inventory and the frontend shows
"host read failed" from it.

## `UiItem::geometry`

The geometry of **the take this instance writes**. Under track FX it is the active take
(unchanged from before); under take FX it is the one at `parent(2)`. Otherwise "an instance on
a non-active take" would point geometry, name and write-back target at someone else's take.

## `UiItem::bound_take`

GUID of the take this instance is **bound** to; `None` = same as the active take (the
behaviour before this change).

Why it is separate from the `active` flag in `takes`: `active` is the **host's** choice (the
one the user toggles with T), the bound take is the **instance's** ownership (whose take FX it
hangs on). Under track FX they coincide; under take FX they often do not. Merging them into
one bit brings back "an instance on a non-active take writes to someone else's take".

## `UiTrack::parent_id`

GUID of the owning folder track (`None` = root level). This is the parent/child relation the
**host** gives (rebuilt from `I_FOLDERDEPTH`), not a private plugin grouping. The timeline sets
`Track.parent_id` from it, so the existing inheritance of parameter roots, synthesis switches
and analysis algorithms works with zero change. It only decides the **parameter root** and has
nothing to do with REAPER's audio routing.

## `UiTrack::has_instrument`

Whether the track has a VSTi (`TrackFX_GetInstrument >= 0`). Used for the MIDI audition
default: with an instrument the HFS sine audition is off by default, to avoid doubling the
host instrument.

## `UiTrack::omitted_items`

The number of items **skipped** in this enumeration round (`0` = complete).

Why it must exist: when a take cannot be read, only **that one item** degrades (I4: no panic,
no whole-round failure). But "an inventory missing one item" and "the user really deleted one
item" look **identical** in a content comparison: both show up as `items.len()` being one
less. Publishing it would present an authorisation jitter as a real deletion: assembly loses
one clip, all 53 instances re-render together and the clip flashes in the UI. With this count
the caller can tell "this round is incomplete" from "this round really changed".

## `UiMidi` hashes

The canonical content hash (blake3) is the **primary** criterion for "did the content change".
The host change token is the **secondary** one. Why both are compared: the canonical hash only
covers what we model (notes / expression / length / tempo map ...). Editing a text/sysex event
in the host leaves the canonical hash unchanged while the host token changes; that kind of
change must also let publishing through, otherwise the plugin keeps an old inventory.

## `UiInventory`-level completeness result

The result of one inventory-scope enumeration: track table plus **whether this round is
complete**.

Why completeness is modelled separately: the inventory is one input of assembly. An inventory
"missing N entries" makes assembly produce N fewer clips, changes `clip_ids` once and advances
the document generation one step, so 53 instances each re-render a round although the user did
nothing (seen three times on 2026-12-12, 18:29-18:30). I11: every replacement of `ui_tracks`
must come from a **complete** enumeration; when incomplete, keep the previous one.

## `same_content`

Whether two inventory enumerations have **byte-identical content**.

Why it is needed: "the host project state counter advanced" (`GetProjectStateChangeCount`) is
only a **hint**: in REAPER, item selection, view zoom and cursor moves also advance it, while
the enumerated content may be unchanged. Taking the hint as truth means clicking any item
(even one unrelated to this plugin) advances `render_epoch` and rearms rendering; an idle
project is stirred into round after round of full mixdowns by this false change channel
(measured on 2026-11-22: 81 mixdowns in 7 minutes, all `cache_reused=0`). The enumeration
result is the truth: identical to the published inventory means this round only records the
token and the render pipeline is untouched.

Why a hand-written field list and not derive: `target` (raw host addresses of item/take/track)
and `change` (a dead field with no reader) do not take part in the comparison. The former is a
host implementation detail, and comparing it would turn "content unchanged" into "changed".
Everything render and assembly consume is in the other fields: full geometry (`PartialEq` of
`HostClipGeometry`), take structure, names, track identity and order. **Any new render-related
field must be added here**, or a real change gets swallowed by this gate.

## Bound take pointer helper

The take (pointer) this instance is **bound** to on this item; track FX or another item gives
`None`.

Why the criterion can only be pointer equality: the take GUID needs another host query, while
the `parent(2)` pointer is already at hand (`HostPlacement::TakeFx` records it). Within one
chunk the pointer's ownership was verified by `ValidatePtr2` at probing time.

## Inventory scope

Scope of this instance's inventory:

- track FX: this track + all folder descendants + tracks it created itself (same as before the
  change);
- take FX: **only** the item owning the take it is bound to. The instance renders only that
  take; listing the whole track (or whole folder) would make the UI show many clips that are
  "visible but not editable and silent", and with two take instances on one track both
  inventories would be identical and fight over the same clips.

When the position cannot be read (`Unbound`) it falls back to track semantics: that is the
behaviour before the change, and listing too much is better than losing items.

## Folder expansion

FX track + (if it is a folder) all its descendant tracks.

Why expand: ARA region sequences have no parent/child edges, so folder semantics can only be
taken from the host inventory layer. When the FX sits on a folder track, the folder track
itself usually has no items; enumerating only it would make the whole group "invisible" and
users would think the plugin is broken.

When the folder structure cannot be read (old host, malformed nesting, an unchecked depth
value) it **falls back to a single track**, exactly as before this change: an optional
enhancement must not bring down the whole inventory.

`adopted` is the GUIDs of tracks **this instance created itself** (see
`DocumentSession::adopt_track`). Why it is needed: "this track + descendants" does not cover
the **sibling track** created by `create_host_track`; that track really exists in the host but
never falls in the range above. Listing "created by itself" explicitly makes the scope complete:
this track + descendants + self-created.

Falling back to a single track means **this round is incomplete**: "cannot see the folder
structure" and "the folder contains only this one track" are two different things. Publishing
the former would make the items on descendant tracks vanish collectively once (assembly loses
a batch of clips) although the user did nothing. The whole round is discarded and retried
next round.

First incomplete reason: as soon as one track / item was not read this round, the whole round
cannot replace the published inventory (I11). Only the first reason is kept: diagnostics want
"where did it start going wrong".

Self-created tracks are not folder descendants and must be added separately. Why a missing one
is skipped: the user may have deleted it. Skipping is one silent fact, while failing the whole
inventory because of one stale GUID is unacceptable.

## `lowest_track_number`

The `IP_TRACKNUMBER` of the lowest host track this instance can see; the anchor for "insert the
new track after it".

Why the maximum and not the last element of the list: the order of `ui_folder_tracks` is
decided by the rebuilt folder tree and does not necessarily match the real top-to-bottom order
in the project. What users mean by "lowest" is the lowest in **project order**, so take the
maximum `IP_TRACKNUMBER`; it is that order.

When it cannot be read it returns `None` and the caller falls back to the end of the project:
the anchor only makes the insert position match intuition, and failing to read it must not
make "add track" fail.

## Per-track enumeration

Skipped items count: see `UiTrack::omitted_items`; it lets the caller tell "an authorisation
jitter lost one" from "the user really deleted one".

Take-FX scope: only the item bound to this instance is enumerated. This filter is the only
place where "this instance renders only one take" shows at the inventory layer; other items'
metadata is not even read.

The active take is the only one that may hold ARA PCM for this instance; other takes only get
metadata.

Why the rate-limit on the revoked-authorisation line: it is the only fingerprint of
"authorisation revoked in the middle of an enumeration", and revocation is **normal**: REAPER
builds an instance per region, and one instance's assignment jitter makes another instance's
running enumeration read no take at all in that round. In the field this line replayed with
every enumeration across 136 seconds. With the limit "it happened" is still countable while the
log is no longer flooded.

The fallback read (notes only) must also announce itself: the controller surface is read-only
this round.

Both degrade reasons are kept: one is "the name cannot be read", the other "MIDI cannot be
read". The handling of the latter (content stays as last round + show a hint) is completely
different and must not be hidden by the former.

Direction was already read together with the SECTION boundary in `geometry_for_take`; it is
reused to avoid calling the host twice for the same take.

Why enumerate first and add the active take afterwards: there is no atomicity guarantee
between the host list and the active pointer (switching take during enumeration makes
`GetActiveTake` miss). The active take must be in the set, or the clip's `active_take_id`
would point at a take that does not exist.

The take bound to this instance: under take FX it is `parent(2)`; under track FX there is no
bound take (write-back keeps using the active take, as before). When the host has no
enumeration interface the bound take may not be in the set: read it directly, and do not fall
back to active (that would point write-back at someone else's take).

Why the empty check is repeated here: the contract of `read_take` is "return `None` when
unreadable", and its only upstream criterion is **this instance's authorisation token**. An ARA
document in REAPER carries dozens of instances (one per playback region), and any instance's
assignment jitter can invalidate authorisation elsewhere in the **middle of one enumeration**,
so the loop above can receive no take at all. The old code indexed directly: `bound_index`
came from `position(..).unwrap_or(0)` when `bound` was `None`, and empty table + 0 was an
`index out of bounds: the len is 0 but the index is 0` panic.

Why "skip this one item" and not "fail the whole round": an unreadable take only means **this
one** cannot show its content this round; failing the whole inventory would turn all the other
items on the same track into placeholders (the user sees "everything is gone"). I4: enumeration
is a total function; any failed read only yields "this one degraded/skipped", never a panic.

The empty table was already rejected above; the following check is an executable statement of
the structural invariant, not a comment that could be optimised away. `bound_index` can only
come from this table (a `position` hit) or index 0 after insertion; out of range means "this
round's data contradicts itself". Skip instead of panic (same I4).

Count mismatch means this round is incomplete: the host says the track has `count` items now
while the inventory has only `items + omitted`; the missing ones **left no trace**
(authorisation jitter made `get_item` return empty, or the host swapped the collection during
enumeration). Treating them as "the user deleted them" is the most expensive misjudgement
here: assembly would lose some clips, `clip_ids` changes and all 53 instances re-render. That
is exactly how "after pasting 52 items the inventory had only 97 left" happened in the field.

Take-FX exception: that scope **intentionally** enumerates only its own take's item (see the
`only_item` filter above), so the counts naturally do not match.

`count` is the host's `i32` (the budget check above guarantees 0..=10000).
