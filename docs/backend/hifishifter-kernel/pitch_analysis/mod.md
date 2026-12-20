# mod.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/mod.rs`

Helpers, types and the public API of pitch analysis. Job decisions are in `analysis.rs`,
scheduling in `schedule.rs`.

## `clip_layout_identity`

The layout identity of a clip id: strip the host/namespace prefix and keep only the part after
the ARA tag.

Why it must be stripped: the same layout has different ids in the two timelines. The document
uses `ara-item-{guid}`, the editor uses `hfs-ui-{pid}-{n}-ara-item-{guid}`. If the layout key
hashed the id directly, the two timelines would compute different keys: a baseline the
document just published would immediately be judged "layout changed" on the editor side and
rebuilt every frame, and vice versa. Keying on the tag suffix (the same technique as
`workspace::host_item_guid`) makes both sides produce the same key.

## `pitch_source_projection`

The clips that take part in original-line / level analysis: the single membership predicate
of the whole repo.

Why there must be exactly one: the cache keys (`build_root_pitch_key` /
`build_root_pitch_layout_key`) and assembly (`assemble_pitch_orig_from_cache`) must consume
the **same set**. They used to filter separately: assembly skipped muted clips and "no source
and no pitch reference" clips, while the key skipped nothing. One extra sourceless
placeholder in the display layer was then enough for the two projections to compute two keys,
and that key has only one slot. Symptom: while idle, 4.5 INVALIDATEs per second, 300
`[pitch:trim]` lines per second and a fully loaded CPU (observed on site, 2026-12-12
18:28-18:31).

There are exactly three membership criteria, each answering "will this clip write a value into
the root array":

1. Not muted (muted: assembly skips it, its segment stays 0).
2. Belongs to this root (sub-tracks included).
3. Has analyzable content: either a source (audio clip) or a pitch reference (MIDI pitch
   reference block). A clip with neither can produce nothing and can only be a placeholder.

Why placeholders must be excluded: a placeholder (no source, no pitch reference) is always
skipped during assembly but would be hashed as `(no_source)` in the key. Whenever it appears
in one projection but not the other (for example present in the display layer, absent in the
analysis layer), the two keys differ permanently while writing the same slot.

## `audible_source_projection`

The members of `pitch_source_projection` that **have audio**; the original level (DYN)
baseline only accepts these.

Why it is derived rather than written again: the level baseline reads PCM, so a MIDI clip that
has a pitch reference but no source must be absent from it (otherwise it never hits the cache
and the baseline stays "partially ready" forever). But the half of the criteria that decides
"which clips belong to this root and which are muted" must be the **same copy** as the pitch
projection: with two copies, a mute toggle would update one curve and not the other.

## `projection_fingerprint`

Diagnostics only ("are the two projections the same set?").

Why it exists: `[INVALIDATE]` only says "the key changed", not why. The two causes seen on
site read very differently: the clip set changed (display 52 / analysis 50, projections
inconsistent) versus the geometry of the same clip changed (a real edit). The fingerprint
hashes only the **identities of the clips that take part in assembly** (namespace prefix
stripped), so "52 vs 50" is visible in the log at a glance, and two projections with the same
set always give the same fingerprint.

## `build_root_pitch_layout_key`

Membership matches assembly (see `pitch_source_projection`): a sourceless placeholder is
always skipped during assembly, so if it appeared in the layout key, "placeholder appears /
disappears" would rebuild the root array every round.

## `build_root_pitch_key`

The content set is sorted by (project start, source path, source window) but the project
position is **not** written into the key. Move / split / trim therefore do not invalidate the
analysis cache; reassembly is the layout key's job. Membership matches assembly: this
consistency is the structural guarantee that "the two projections compute the same key":
whichever one gains or loses a sourceless placeholder, the key is unaffected.

The sort key must also be a content identity. It used to sort by `source_path`, which is
view-dependent (the ARA source's persistentID in the render view, the materialized copy's path
in the editor view). The two views could then sort differently and compute different root
keys, with one slot written alternately by two projections.

Content identity first: see `crate::state::ClipContentIdentity`, the only view-independent
content identity (render view and editor view read the same value). When it is missing, fall
back to path + file signature; that path only serves legacy projects without a publisher and
external drag-ins. The generation comes from the registry: `pitch_analysis::cache::content_generation`
is the single authority.

## `PitchJob`

Minimal description of one `pitch_orig` assembly job: the target root track and the cache key
of this assembly. It used to also carry `timeline` (a root subtree snapshot) plus
`frame_period_ms` / `target_frames` / `algo`. The latter three were only read by the deleted
old analysis pipeline, and `timeline` made every `maybe_schedule_pitch_orig` clone a full
`TimelineState` for nothing, although that function has dozens of call sites on the timeline
edit path. All of it was removed together with the old pipeline.
