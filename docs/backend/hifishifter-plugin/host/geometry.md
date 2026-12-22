# geometry.rs

Source: `backend/hifishifter-plugin/src/host/geometry.rs`

Read-only host metadata of real takes. Native marker units and slopes are unverified and are not
used as kernel render coordinates.

## `host_value_compatible`

Why there is a single global criterion: binding used `1e-7 + 8*eps*max` (`render/extension.rs`)
while split planning, the write-back precheck and the clipboard each wrote their own `1e-6`. The
asymmetry creates windows of "planning accepts, binding rejects" (or the reverse), which users saw
as "split/drag occasionally reports host clip changed". Binding, planning, write-back and clipboard
now share this one criterion.

Why a relative tolerance and not a pure absolute one: `Clip::playback_rate` is f32 in the kernel
and the write-back precheck compares it with REAPER's f64 `D_PLAYRATE`; the f32 round trip alone has
about 1e-7 relative error. A pure absolute threshold would judge that normal rounding as "the host
changed". The relative term absorbs it and the absolute term covers quantities near 0.

The implementation lives in the kernel: the geometry classifier
(`hifishifter_kernel::editor::param_geometry`) uses the same criterion (it judges "is this host edit
a move/stretch", the same question as the write-back precheck). Two thresholds could make "the
classifier says unmoved, write-back says moved" possible, so this function only forwards and the
threshold exists once, in `hifishifter_kernel::host_value::compatible`.

## `HostClipGeometry::play_rate_signed`

The raw signed `D_PLAYRATE`. Why keep the sign rather than take the magnitude like `playback_rate`:
REAPER expresses reversal **two** ways: a negative rate, or the reverse bit of the `SECTION` `MODE`
(the host itself writes `MODE 3`). The standalone app's direction rule is
`play_rate < 0 || section_mode_reversed` (both sources count); the plugin used to `.abs()` the sign
and recognise only the direction bit, so a take that expresses reversal only by a negative rate was
**silently rendered forward**: wrong audio instead of an error. `playback_rate` stays the magnitude
for direction-independent consumers (window width, cache keys).

## `HostClipGeometry::section`

The SECTION bounds (`offset` / `length`) from `PCM_Source_GetSectionInfo`. They used to be declared,
passed to the host and then **discarded**. They are the "addressable source range of this take", the
input the shared solve (`hifishifter_kernel::take_geometry`) needs to determine the mirror axis;
without them the plugin could only guess the axis from the full media length and would be wrong on
projects with explicit SECTION bounds. `None` when unreadable.

## `HostClipGeometry::auto_fade_*`

Authority: fades have exactly one authority, the plugin. The host's two `*_AUTO` fields are
**derived** values: REAPER writes them by project-level auto crossfade at the moment `D_POSITION`
lands, and only afterwards does the plugin write back with its own algorithm. Mirroring the host's
value into the model produces "after switching off auto crossfade the envelope flashes and then
returns" (two authorities at once).

On read: if the plugin **wrote** this item in this session, use the plugin's recorded value
(`NativeHost::auto_fade_intent`); if it did not (cold load), seed from the host value so the
crossfades already in the project are not lost.

The `*_host` fields are **mirror readings** of `D_FADEINLEN_AUTO`: they feed diagnostics and drift
comparison and never the model. "Host and model disagree" is a useful fact (the user may really have
dragged in REAPER) but it is **not** user intent; storing it separately gives self-healing (the next
write writes both sides' auto back) a criterion.

## `HostClipGeometry::loop_source`

Why item level: REAPER's loop source is an **item** property (the official header lists `B_LOOPSRC`
in the `GetMediaItemInfo_Value` table), the same source as the RPP `LOOP` line, not a take property.
The kernel's `Clip.loop_enabled` semantics (wrap modulo the **whole media**) match it, and the
plugin's materialised PCM is the complete source, so the reading can go to the kernel directly with
no change to the render path.

Why `false` and not `Option` when unreadable: the same discipline as `reversed`; failing to read is
the safe default (no loop / forward). Wrapping is additive: switching it off only loses a wrap and
never points content elsewhere; direction unreadable renders forward, the same "do not block
rendering" degradation as `loop_enabled`.

## `HostClipGeometry::source_file_name`

Used as the fallback identity of media grafting: when the user switches the active take to another
take of the **same file** (duplicate take, switch active take), the GUID no longer matches but the
file is identical: the same authorized PCM, so the authorized media can safely be attached instead of
showing a placeholder on a clip that does have audio.

## `HostClipGeometry::source_length_sec`

Why the inventory layer reads it itself: the kernel cannot do without it for two things, and the
plugin used to borrow it from ARA: the reversed **mirror axis** and the loop **wrap period**. The
ARA reading requires the region to have claimed this item, yet "the host just dragged an item out of
the region geometry range" is the normal case, and at that moment the reversed window cannot be
restored and the loop period degrades to the clip length (no loop at all, silent second half,
observed on a real host). The host's own reading has no such precondition.

## `RenderFacts`

Host fact snapshot that ARA **does not provide** but that changes the render result (the
render-relevant subset of `ara::mapping::LOST_FIELDS`).

Why a separate layer rather than part of `HostClipGeometry`: geometry is bound **per region** and is
UI-oriented; this group is **per item** and purely render input. Mixing them would let "UI geometry
changed" and "render input changed" pollute each other, and the report "the host changed direction
and the plugin does not re-render" was rooted exactly in `render_epoch` following only the **fade
length** while direction / loop source / channel mode had no writer.

Why keyed by item GUID: the same identity as `project_host_take_facts_locked` (clip id
`ara-item-{guid}`; the item is the smallest unit of the host inventory and also exists for items not
yet claimed by ARA).

Use: any change advances `DocumentSession::render_epoch`, so `PreparedVersion` (the render cache
key) and the workspace projection fingerprint both invalidate. This is the **only** path of "the host
changed, the plugin re-renders at once" and no longer depends on somebody remembering to bump.

## `RenderItemFacts`

Why two sources: the first three fields (`reversed` / `loop_enabled` / `channel_mode`) are host
facts **ARA cannot express and only the native extension provides**; the last three (`timestretch` /
`content_fade_head` / `content_fade_tail`) are the opposite: **the ARA region itself has them**. They
sit in one struct because their effect is the same (they change the render and must advance
`render_epoch`), not because they come from one API. Any "ARA can provide" render input should be
registered here, avoiding another "somewhere forgot to bump by hand" gap.

## `RenderFacts::from_items`

`#[cfg(test)]`: production must use `merge_native_fields` / `merge_ara_fields`, the only correct way
for two writers to share one table; whole-table construction is the counter-example of both. It is
kept only so tests need not re-implement the merge semantics to build a "previous round".

## `RenderFacts::merge_native_fields`

Why not "replace the whole entry": one document can have two writers. An editor instance with a
native extension provides these three (ARA cannot express them, see the two-source note of
`RenderItemFacts`), and a playback instance without a native adapter can only provide the ARA three.
Whole-entry replacement makes the two writers **alternately reset each other's truth to defaults**,
so the facts flip each round between `loops=1` (truth) and `loops=0` (default), every round judges
"render facts changed", advances `render_epoch` and fans out a re-render of all instances. This
positive feedback was observed in the field as 1,420 mixdowns and 15,742 log lines in 136 seconds on
a project **nobody was operating**.

Semantics of `drop_missing`: the key spaces of the two writers are not always the same: the native
branch uses host item identity, the ARA-only branch has only `ara-region-{key}` when there is no item
inventory. Letting one side delete the other's keys with "I did not see it this round" mixes a shared
key space with an exclusive one. `drop_missing` is therefore **the complete key set this writer owns
this round**: given => converge to it, `None` => upsert only, never delete.

## `RenderFacts::merge_ara_fields`

A dedicated merge, symmetric to `merge_native_fields`: whole-entry replacement would reset the native
fields to defaults and the two writers would ignite each other.

## `item_row_from_host`

Why this layer is a pure translation without judgement: assembly ("which clips exist") and the
inventory ("what is in the host") are two things. Welding "read the host" to "decide what to draw" is
the cause of "one item drawn as two clips", where two paths each interpreted the same host reading.
This function only converts shape; every choice belongs to the assembler
(`hifishifter_kernel::editor::assembly`).

Why a row is built even without takes: when the host has no take enumeration, `UiItem::geometry` is
still **the authoritative geometry of the take this instance wrote**; an empty take list would leave
the assembler without a source window and the clip would display "offset pending" although it has a
geometry.

The host's own total source length is preferred (`GetMediaSourceLength`): it does not depend on ARA
having claimed the item, so at the moment "the host just dragged the item out of the region range"
the reversed mirror axis and the loop wrap period remain known (`ara.loop-period-unknown` was
observed on a real host, making that clip not loop at all with a silent second half). Only when
unreadable stays `None`, to be filled from the ARA side after the clip once had a region (see
`DocumentSession::rebuild_timeline_locked`).

The bound take wins: under track FX `bound_take` is `None`, behaviour identical to before (take the
host's selected active take); under take FX it points at the `parent(2)` take. The clip's
`active_take_id`, loop period and flat projection all describe "the take this instance renders", and
taking the active one would point them at **another** take (the other half of "the conversion
succeeded but the pitch landed in a different take" on multi-take items).
