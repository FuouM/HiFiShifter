# assembly.rs

Source: `backend/hifishifter-kernel/src/editor/assembly.rs`

Host-item-first clip assembly: the **single** clip set. Inputs are two tables (an item table
and a region table), the output is one clip list.

## Why this module exists

The plugin used to produce the same clip in two places:

- `ara/mapping.rs` built one per **ARA playback region** (one per loop section);
- `editor/workspace.rs::present_host_inventory` built another per **host item**.

The two were related by "all four geometry fields equal and unique". But REAPER gives a
**loop-extended** item several regions, one per loop section, while the item's own `D_LENGTH`
is the whole span. Those regions can **never be equal** to the item: they get no item identity
and no merge logic picks them up. The result was "extend a loop, N extra clips appear in the
UI, and none of them can be dragged".

The fix is not a smarter merge, which only pushes the hole to the next inconsistent dimension
(length, rate, source window, direction ...). The fix is to **give clips a single source**:

> When the host exposes items, **one item is exactly one clip**; a region no longer produces
> a clip, it only answers "which part of the material plays during this time".

## Why a pure function, why in the kernel

It reads two tables and writes a clip list. It touches no host, no lock, no ARA, so it can
(and must) live in `hifishifter-kernel` and be covered by unit tests.

## Relation to the previous behaviour

With empty `items` the module behaves **byte-for-byte** like the old
`ara_document_to_timeline` (ARA-only hosts: Cubase, Studio One and others that do not expose
items). All existing mapping tests run on this fallback path, so "zero regression" is
assertable rather than a promise.

## `RegionRow::clip_id`

Why the caller supplies it instead of deriving it here: the identity comes from the region key
and the host model-ref (see the plugin-side `MappingIdentities`), and the rule "fall back to
the document index when the key is missing" is known only to the mapping layer. Deriving it
again in the assembler would write one identity from two sources, which is exactly what this
round removed.

## `RegionRow::modification_id`

Why assembly needs it: `TrackBindings` (the cross-session track signature) is built from
`(modification, source)`, and it is the only evidence for "is this still the same track".
Without it the assembly output could no longer rebuild that table.

## `RegionRow::degenerate`

The region's source window is entirely out of range, with no readable material.

Why the row is still produced (I9): any mapping anomaly may only degrade one piece of audio,
and must never make a clip disappear from the timeline. A degenerate row keeps media identity,
name and geometry and only collapses the source window to empty; the renderer then outputs
silence, and the UI shows a named, silent clip. Previously such regions were skipped
entirely: the item got no media identity, the UI showed a placeholder that waited forever for
"the host to finish audio allocation", it never entered `clip_ids`, and the display and
analysis projections differed permanently.

## `Assembly::timeline`: clips must have a track

The assembled track rows come from the **region side** (`ara-sequence-*`), and MIDI items have
no ARA region, so their clip can only take the track id from the host inventory
(`host-track-{guid}`). That track is not in the region table, so "a clip pointing at a
non-existent track" would be the normal state of the assembly output. Downstream
(`workspace_timeline_locked`'s parent-chain resolution) treats it as "track identity missing"
and fails outright, so one MIDI item could make the whole workspace timeline unopenable (the
user saw an error and every clip stuck as a placeholder).

The fix lives in the assembler: it already knows which clips exist, and adding a placeholder
track is structurally correct (track name/order are overwritten later by the inventory
projection) instead of every reader working around it.

## `region_belongs_to`

The only criterion is **containment**:

    row.start >= item.start - EPS
    row.start + row.duration <= item.start + item.length + EPS

Why not "equal geometry": a loop-extended item gives N regions, one per section, which never
equal the whole item; the old criterion was always false there, and that was the cause of the
user report.

Why not "intersection": intersection would attach a region spanning two items to both.
Containment is REAPER's actual shape (a region is always inside its item), and an
out-of-range region should be **counted**, not guessed.

Why no "same source" criterion: ARA's `source.persistentID` and the host's
`GetMediaSourceFileName` are two unconnected domains (an opaque host-assigned handle versus a
file path), and nothing in the repository can match them. Inventing a "file name == source
name" heuristic is exactly the kind of guess this round removed: it would give a **wrong**
answer for the common layout of two items using the same file, where containment is right.

## `attach`

Candidates are ranked by **smallest span**, then **smallest start**; still tied means
ambiguous and no attachment.

Why the smallest span disambiguates: when the host splits an item into several regions, the
region span is strictly smaller than the item span; when two items overlap in time, the one
that holds the region most tightly is the one it belongs to. When both are equal (two items
with identical geometry) any criterion would be a guess, and a wrong guess writes back to the
**wrong** item, so `None` is returned honestly.

## `assemble`

Track ownership: when the item has regions, take the **first region's track**, otherwise
`item.track_id`. The plugin's model identity of a "track" is derived from the ARA region
sequence (`ara-sequence-{key}`) and the parameter curves are indexed by it; the host track
GUID is only a naming in the presentation layer. Letting the item's clip land on the track of
its own region keeps parameter curves from being re-keyed wholesale when the host inventory
arrives one round late.

The fallback path (empty `items`) must also record `spans`: it is not only a reading of "how
many regions one clip took", `clip_ids` (region key -> clip id) is derived from it. Without
that line `clip_ids` would be permanently empty on an ARA-only host, and since
`workspace_timeline_locked` filters by it, **no clip at all** could be published.

Per-item failures must be rate-limited: one bad item rarely breaks only itself, a whole batch
paste in the host would report the same cause dozens of times, while "cannot be assembled" is
only worth a single look.

## `clip_for_region`

Why not a struct literal: `Clip` has more than fifty fields that all depend on serde defaults;
a hand-written literal gives every default **two** sources (serde and here) that will
eventually diverge. Going through the same deserialization path makes the clip produced here
field-for-field the same as the one made when the product loads a project.

## `clip_for_item`

`media` is the first region attached to this item. It only provides the media identity (ARA
source persistentID) and no geometry: geometry must come from the item and its takes,
otherwise "the length of a loop section" would again cover "the length of the whole", which is
the original defect.

Degenerate region => empty source window: the item's ARA source window is entirely out of
range (material replaced, or host conversion error). Geometry and media identity stay as
usual, but the **audio** must be silent. An empty window is the only expression of "no
readable samples"; the renderer outputs silence for an empty window instead of reading
non-existent material.

When no window can be obtained the host coordinates are kept: dropping them equals "the
user's clip in the host vanishes from the plugin", far worse than "offset pending". The same
holds for an unreadable direction (`reversed: None`): the UI still sees the segment (it can
be selected and drawn on), while render and projection do **not** treat it as forward (see
`ara.reversed-window` in `project_host_take_facts_locked`).

## `inherit_media`

Lends the media identity published in the **previous round** to clips that found no region
this round.

Why it exists: the two inputs of assembly are not facts from the same instant (see
`DocumentSession::rebuild_timeline_locked` and the notes on `assembly_dirty`). After an item
moves and before the region table catches up, `attach` returns `None`, so
`clip_for_item(item, track, None)` writes `source_path` as `null`: a clip that **had** a
source is downgraded to "waiting for the host to finish audio allocation", and the downgrade
is final: no waveform, no original pitch line, and no PCM for the renderer.

But "which source does this item use" is a **document-level fact** (`AudioSource.persistentID`
is written by the host in `addPlaybackRegion`, independent of geometry): it does not change
because the item moved 0.39 s. So the lend only happens when three criteria hold together, and
only the media identity is lent; geometry always comes from the item.

Criteria (all three must hold):

1. The clip's active take has no source this round.
2. The previous round had a source for the **same clip id**, and that source is still in
   `live_sources` (some region row still points at it). When the host reclaims a source it
   must not be lent, otherwise an already invalid sample would be reattached.
3. The active take identity is unchanged (`active_take_id` equal). When the user switches
   takes, the previous take's sample must not be attached to the new take (that is a fault
   `take_switched` has to report, not one to hide).

The return value is the number lent (a reading: how many clips kept their waveform by
inheritance this round).

Why the identity is lent as well: `ClipContentIdentity` is the whole input of the content key.
Lending `source_path` without the identity would fall back to "computed from the path" this
round, while the render view and the editor view have different paths, and the two keys would
be back. The flat projection must be re-materialized too (`Clip::source_path` projects
`active_take()`), otherwise the UI would still read an empty `source_path`.

## `inherit_presentation`

Lends the presentation fields published in the **previous round** to clips reassembled this
round.

Why it exists: the assembly input ([`ItemRow`]) only describes **geometry and media
identity**: `guid / track_id / name / start_sec / length_sec / takes / active_take /
loop_source / muted / gain`. Fades and the snap offset are not in it: they are neither
geometry nor media identity, they are facts the host once told us through another path
(inventory / geometry solving).

So each clip made by `clip_for_item` has serde default 0 in these eleven fields. Assembly
re-runs after **every inventory refresh** (about 4.5 times per second while an item is
dragged), so "publish a clip" erased the fades to 0 every round, and another step
(`project_ui_fades_locked`) restored them. That step only speaks when the host geometry cache
is valid this round, and an assembly publication advances `document.revision`, which
invalidates the cache, so it said nothing; the user saw the fade envelopes of **all** clips
flash back to zero length at once and recover on the next beat.

Rule: **assembly is not the authority of fades.** Its output for these eleven fields always
means "not observed", never "observed 0". So the values of the **same clip id** from the
previous round are copied unconditionally: the clip id is `ara-item-{guid}`, stable for one
item, and "the user set the fade to 0.25 s" does not change because the item moved 0.39 s.

This is the same discipline as `inherit_media`: **a publishing action must carry along what
it cannot derive**, rather than leave it for the next action to patch.

Auto crossfades are a separate field group from manual fades (see `Clip`); lending only the
manual group would still flash when auto crossfade is on. S is the second curvature axis that
only exists on hosts >= 7.81 and is not geometry either.

The return value is the number lent (a reading: how many clips kept their fades by
inheritance this round).
