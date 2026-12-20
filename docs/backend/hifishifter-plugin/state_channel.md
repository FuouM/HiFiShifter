# state_channel.rs

Source: `backend/hifishifter-plugin/src/state_channel.rs`

Plug-in side edit state. Clients may only submit parameters; the host's clip geometry is
always authoritative. `EditState` is the persisted, plug-in owned part of a document: the
parameter authority (sparse runs in project time), track mix, identity bindings, fades,
per-clip local properties, syllable caches, MIDI pitch sources and previews, parameter
block edits and private groups.

## `empty_state_payload`

Returns the empty state payload used when the controller channel has no owner yet. The
VST3 edit controller falls back to "encode an empty [`EditState`]" when the owner is
missing. Letting the shell construct an [`EditState`] would promote the whole state model
(authority table, tracks, bindings, fades, ...) to a shell-visible API, a large surface
that is purely implementation detail. The shell only needs "a valid empty payload", not
how it is built.

## `STATE_VERSION` (module alias)

The current archive format version (the value `EditState::encode` writes into the
`version` field). Why a module-level alias: tests of the shell check the version number in
the archive bytes while [`EditState`] itself stays private (the shell does not need to know
the whole state model). This one number is a wire-format contract and can be public.

## `ClipLocalState`

Per-clip properties owned by the plug-in that the host cannot express.

Why separate storage: clip colour and formant morph have no counterpart in the host (the
host reports only geometry and media), and `session.timeline` is replaced wholesale on
every `ensure_loaded`. Only data that lives somewhere with an authoritative source and is
re-seeded at the common projection entry survives the next rebuild. This is the same
problem `fades` solves the same way (see `EditState::fades` and `EditState::apply`).

Why the key is the clip id: in the timeline `apply` receives, clip ids look like
`ara-item-{item GUID}`, the stable item identity of the host. The convention matches the
keys of `fades`, so entries still match after a cold rebuild.

`formant_morph` is a render input (the kernel DSP reads it), so it must be seeded together
with the clip; otherwise the sound would return to the unmorphed version after a reload.

## `midi_take_key`

Key of the MIDI role / preview settings. JSON map keys must serialize as strings, so clip
and take identity are joined with a unit separator that cannot appear in an id.

Why the GUI namespace must be stripped: the same setting is read through two id spaces.

- The write entry is the editor timeline (`EditorSession::timeline`): clip and take ids
  carry the `hfs-ui-{pid}-{n}-` prefix (see `sync_host_takes` and
  `EditorSession::rewrite_ids`).
- The read entry is the document timeline (`DocumentSession::workspace_timeline_locked`):
  both are bare host identities.

If a key were stored in the write-side shape, the read entry would never find it. The
symptom was "convert a MIDI take to a pitch reference, and the next host refresh turns it
back into a MIDI take". This is not a cache problem; there are two key spaces.
Normalization lives in the single key constructor, so the two readers can no longer
disagree.

## `midi_clip_pitch_source_key`

Clip-level default for the pitch source (the key has no take segment).

Why a second key: when a new host MIDI item is created, its take GUID is not known yet
(`CreateNewMIDIItemInProj` returns only the item), yet the decision "import as pitch
source" has to be recorded then. Otherwise the next list refresh overwrites `midi_take`
with the host snapshot, and the default of `read_midi_take` (not a source) erases the
user's decision. The clip-level key says "is this clip's active take a source by default";
the take-level key ([`midi_take_key`]) says "the one the user explicitly changed", and the
latter wins.

## `EditState` fields

- `authority`: the only user-edit authority: sparse runs in project time, no display
  arrays, no default values.
- `params`: display cache kept for old archives and old tests; no runtime read path may
  treat it as edit truth.
- `fades`: HFS-owned shapes keyed by the stable REAPER item GUID; never written back into
  the host shape/c/S fields.
- `take_syllables`: syllable analysis cache. The key must contain both clip and take
  identity: ARA clips are rebuilt from host geometry on every `ensure_loaded`, so only ids
  stable across rebuilds can be validated. The value is still the kernel's
  `TakeSyllableAnalysis`, so the invalidation rules (algorithm version, source digest) live
  in one place.
- `midi_pitch_sources`: plug-in private pitch sources (the host provides notes but not
  "this take is a reference").
  - Why the value is an `Option`: the **presence** of a key means "the user decided", the
    value means "what they decided": `Some(options)` = a source, `None` = not a source.
    Missing = never decided (keep the import-time default), so a take read back from the
    host is not silently altered by an empty table.
  - Why it must be persisted: the host stores only notes, not "which channel is the
    reference". Without this, after choosing channel 3 the next refresh returns to all
    channels.
- `legacy_midi_roles`: old archives: MIDI role table. Folded into `midi_pitch_sources`
  when read, then cleared.
- `legacy_midi_pitch_references`: old archives: pitch-reference options, read only when
  the role is "reference".
- `midi_previews`: plug-in private MIDI audition settings.
- `param_block_edits`: the only user-edit authority of parameter blocks: root to the
  Take source-domain edit set. Why independent from the audio authority: blocks are
  discrete segments while curves are continuous functions; a host rebuild must not turn
  the user's block edits into part of a curve run. The view is not stored here and is
  composed again after restore.
- `groups`: plug-in private parameter groups shared across components. GUID relations take
  no part in REAPER folders or audio routing.
- `needs_rebind`: after a component restore, association is deferred until the complete
  ARA graph is ready; per-object creation must not apply new ordinals by mistake.
- `unbound`: entries (track ids) that **could not obtain a persistable identity**.
  - Why this tier exists: a missing identity used to be a **global** criterion: one
    record without a binding invalidated the whole payload (`restore` errored, `encode`
    errored). But "this track has no region right now" is a normal state (the user just
    inserted the plug-in, just deleted every item on a track, or the host has not yet
    delivered geometry), so one of the most common project shapes, an empty track, made
    the whole archive invalid. The downstream effect was `encode_archive` falling back to
    an empty payload, so all of the user's parameter curves were overwritten by an
    **empty block written to disk**. That is data destruction, not a display problem.
  - Now a missing identity affects only its own entry: the data stays, is not applied, is
    not put in `bindings`, and is reported in diagnostics as `unbound=N`. See the filter
    in `EditState::apply`.
  - Why it is not archived: it is a synonym of "no entry in `bindings`"; writing it would
    only duplicate. `EditState::restore` recomputes it by the same criterion, so it costs
    no format generation.
- `arrived_in_edit_session` (G5): whether we were inside an ARA edit session when this
  payload **arrived**.
  - Why it is the criterion for "overwrite the online state or not": an undo/redo restore
    session is conceptually an edit session (`ARAInterface.h:2938-2943`), and there the
    archive **must** overwrite (undo is authoritative). An old payload handed back while
    switching screens or reloading a take is not: the online state is newer, and
    overwriting would be a rollback.
  - Why it is not archived: it is a property of the **event** "how this payload arrived",
    not user data.
- `arrived_in_host_replay` (G5): the host is **replaying its own undo stack** (rather than
  handing the same payload over again).
  - Why separate from "edit session": an edit session is the ARA restore channel, but the
    undo point of a parameter edit is the **VST3 component state**; on Ctrl+Z the host
    goes through `setState`, with neither `beginEditing` nor the plug-in's own undo button.
    Without this flag "undo" and "repeated delivery" could only be guessed, and a wrong
    guess is wrong in both directions: judged a repeat, undo does nothing (the user report
    "undo is not wired in at all"); judged an undo, a screen switch rolls back the line
    just drawn.
  - Why it is a property of the event: same as above, it describes how the payload
    arrived, so it is not archived.
- `from_archive` (G5): the payload came through the **ARA document archive** channel (not
  the VST3 component state).
  - Why the distinction: the two channels have different authority semantics. Component
    state is the archive of **this instance**, which the host uses for undo and track
    duplication, so restoring is authoritative. A document archive arrives on screen
    switches, take reloads and project reopen; **only** project reopen (online state
    empty) and undo (inside an edit session) are authoritative. The others carry **older**
    values, and overwriting is the "parameters roll back" the user sees.

## `TakeSyllableKey` / `take_syllable_map`

The ARA clip id derives from the host item/region identity and the take id from the take
GUID, neither from array ordinals, so both still match after a cold rebuild and project
reopen. JSON object keys must be strings; the syllable cache is keyed by a stable struct,
so it is encoded as an ordered `(key, value)` array. That avoids joining two identity
fields into an irreversible string and keeps the ordering deterministic.

## `BindingPick` and `pick_binding`

`BindingPick` is the three outcomes of one cold-restore identity match: a unique
candidate (accept), several tied candidates (**reject**: picking one would hang parameters
on someone else's track), or no overlap at all (not observed in this round, keep
waiting).

`pick_binding` finds the host track for a saved identity during cold restore: the
**unique largest overlap**.

Why not equality: the saved identity is "the (modification, source) pairs of all regions
on that track". Every host edit may add one, remove one or replace a modification (split,
delete, REAPER rebuilding an item), so item-by-item equality almost never holds in a real
project and the archive could never be merged again. With zero overlap it is still zero
evidence and must not be guessed.

Why a tie must be rejected: two equally similar candidates mean this round's model graph
cannot tell them apart; picking one would attach the user's parameters to the wrong
track. Better to keep waiting than to make that error.

Steps inside:

1. Item-by-item equality comes first: the strongest evidence, the host returned the
   identity unchanged.
2. Overlap: "one region more or fewer" is the normal shape of the same track.
3. Source-only fallback: when the host rebuilds an item it may give a new modification id
   with the same source. Accepted only when the source overlap is the unique maximum; the
   same file shared by two items ties and is still rejected. Why this tier is for cold
   restore only: on the online path "same source, different modification" is **another
   take** (the user switched take or duplicated new content), not "this track was
   renamed". Treating it as a rename would move someone else's curves, a much worse error
   than "not shown this round".

`unique_best` takes the candidate with the unique highest score; a top score of 0 means no
candidate.

## `EditState::is_pristine`

Whether the state **never held anything** (project reopen, plug-in just inserted). Why it
decides "overwrite or fill gaps": on a cold start the online state is empty and the archive
is the only data source, so it has to be installed whole. A stale payload arriving at run
time is different: it carries **older** parameters, and overwriting is the "parameters roll
back" the user sees.

## `validate_*`

The fade table and the per-clip local table are bounded (count and colour length capped) so
untrusted state cannot exhaust memory; fade keys must be fixed GUIDs, because a cold reopen
must not associate by session clip ordinal. The syllable cache is bounded and every span
must be finite, positive-width and time-ordered source-domain seconds.

## `EditState::reconcile`

Refreshes members when the live graph has clearly assigned ownership; restore accepts only
a unique complete identity set, and on failure the original state is kept.

T-C6: an entry without identity no longer fails the whole state; it goes to `unbound`: data
kept, not applied, not in `bindings`. Previously "no identity" and "identity does not
match" shared one `Err`, whose upstream effect was "the whole archive is void", a cost out
of all proportion to the benefit: one empty track could trigger it.

The red line did not move: an entry that **has** an identity but matches no unique track is
still an `Err`. Guessing by session ordinal would hang parameters on someone else's track,
a far worse error than "one entry fewer restored". The difference is "never bound" versus
"bound before, but no longer matches".

### The empty-binding-graph guard (G2)

An **empty** binding graph is not evidence; it means "nothing was seen this round".

Why it must be stopped here: this function runs on **every** `end_editing`. While the host
is starting, rebuilding sequences or has not delivered geometry yet, `track_bindings` is
empty. If it continued, "every record has no host identity" would be judged "all these
tracks were deleted" and the whole edit state would be cleared; the user would see "I did
nothing and the parameters are gone".

Why only the live branch is guarded: the strict cold-restore contract (`needs_rebind`) must
stay: there "the host gave no identity at all" means "cannot merge yet", and continuing
would judge the archive "identity missing" and reject it wholesale (the semantics pinned by
`restored_edits_refuse_...`). In the live branch an empty graph is only "nothing was seen
this round".

### T-D1: identity is "unique largest overlap", not set equality

The old criterion required the identity vector the host gives **this time** to equal the
archive **item by item**. But the value of `bindings` is "the (modification, source) pairs
of all regions of the track", and each host edit may add one, drop one or change a
modification: splits, deletes and REAPER rebuilding items all hit it. So "set equality"
almost **never** held in a real host and the archive could never merge again; the user saw
"could not read back the previously saved parameters" on every edit as the direct result of
this contract.

The criterion changed, not the red line:

- zero overlap: no guess, still an error (wait for the next round, payload kept);
- exactly one candidate overlaps: accept (one region more or fewer is the same batch of
  sources);
- several tie for the largest: still refuse (that is the real ambiguity).

Refusing ties is the floor of "I2 identity monotonicity": two equally similar candidates
cannot be chosen between.

### The live branch

A live track is already tied to a real sequence edge, so membership changes within the
track do not drop edits.

(G2) This track did not appear in the binding table this round. It may only be
**temporarily** invisible (the host is rebuilding the region sequence, geometry not yet
delivered, mid-edit), or it may really be deleted. In both cases "keep the data, do not
apply" is safer than deleting: deletion is **irreversible** data destruction, while keeping
only leaves this record out of the projection for a round.

But "renamed" and "deleted" must be told apart: the root track id comes from the host's
realtime key, which necessarily changes when the host rebuilds a region sequence. The old
implementation treated that as "track deleted": data kept, not applied this round. That is
safe for **persistence** but fatal for **display**: the new id has no old arrays, and when
the projection is incomplete the "install the new root whole" step of
`merge_root_projection` stamps a default-valued array over the whole track (the user sees
"after a split the whole track's parameter line falls back to default").

The criterion is the **same** as for cold restore: only a unique largest overlap claims the
record, ties and zero overlap still do not guess. The strength of evidence is the same,
and the cost of "no result" drops from "the whole archive does not merge" to "not applied
this round".

A mute / empty track is not an identity loss: the live sequence is still clear, so the
previously persisted members are kept for un-mute and saving. The cold-restore branch still
rejects empty or ambiguous identities and must not guess ownership from the old track
ordinal.

Live ownership is already proven by the host's region assignment; duplicated tracks
legitimately share modification/source. `restore` still demands exactly one identity match
in the candidate set and must not guess from the old track ordinal alone.

### Why `unbound` entries are left **untouched**

Their data is the user's asset (curves, mix, algorithm choice). Dropping them would mean
"we could not tell whose they were, so we threw them away". When kept, `apply` skips them
by `unbound` (no ownership guess) and `encode` writes them back unchanged (a later plug-in
version, or the next time host geometry is stable, may still restore them).

### Root ids changed, curves must change root too

The authority is root-scoped. When the host rebuilds a region sequence the root track id
necessarily changes; without re-rooting, "all edits of that track disappear" (the user
report "after reopening the project the curves are gone"). `remap_roots` does the same in
the authority layer, and it is the **only** thing that needs re-rooting: there is no second
copy of the curves.

Why the revision advances when something was renamed: the next `ensure_loaded` re-reads a
view with the new keys; otherwise the editor would keep a baseline with old keys until the
next host edit.

## `EditState::merge` and `merge_params`

`merge` copies only user curves and existing track parameters; it does not accept clients
moving or replacing clips. It is now only a forwarder: the write-back payload of the
workspace hand-over carries **only the fields that are actually read** (curves + five
writable fields per track) instead of a whole `TimelineState`. The validation rules did
not change, only the entry narrowed, so this stays a thin wrapper over
[`EditState::merge_params`] for existing tests and call sites.

`merge_params` validates and merges the two things the **user owns**: parameter curves and
track mix.

Why clip geometry is not accepted: the host owns geometry. A client sending geometry only
gets it discarded, and "send something that will be discarded and then validate it on the
receiving side" was the biggest source of misunderstanding in the old protocol (the old
`Commit` carried a whole `TimelineState` of which only two parts were read).

Inside:

- The old entry must be taken out first: "keys the client did not mention must be kept"
  (see the three-state static-parameter merge) needs the previous entry. The old
  implementation took entries with `entry().or_default()` after clearing the table and
  always got defaults, so the three-state merge degraded into wholesale replacement on the
  spot. `merged` is a clone of `self`; `take` only takes over ownership, no extra array
  copy.
- Only static parameters are inherited from the old entry: all other fields come whole from
  this payload. Curves are recomputed by display composition, and derived arrays
  (`pitch_orig` / `dyn_orig`) are always provided only by the baseline layer. Keeping the
  whole old entry would let derived arrays bypass the baseline layer into the online
  state.
- Static-parameter three-state merge: keys sent overwrite, keys explicitly marked removed
  are removed, keys not mentioned are kept. Cloning wholesale would let "submit only some
  keys" wipe the other settings along; it is the same class of defect as "submit only some
  roots", and its next outbreak has the same form: "some parameter mysteriously stops
  working". The delete intent is valid only for this merge and is not stored in the online
  state.
- T2: derived arrays never come from the client. `pitch_orig` / `dyn_orig` / `tension_orig`
  are provided only by the baseline layer (`DocumentSession::publish_baseline`). This code
  used to fill in the client's copy when the target was empty, so "the client returns an
  older analysis result" overwrote the new baseline, and the user saw the parameter line
  return to old original values.
- Component scope: roots in this component's host view are redefined by this payload; the
  other roots are kept. Roots are not deleted by the host subset passed in this time,
  because the caller may submit only a part of the workspace.

## `EditState::apply`

Overlays the persisted parameters on the current host geometry; old track records do not
create imaginary tracks.

- A restored record whose identity association is not finished must never be applied along
  the old session ordinal.
- Why filtering per entry and not returning wholesale: missing identity is a **per-entry**
  fact. One empty track without regions does not mean the curves of the other ten tracks in
  the same payload should be dropped. The criterion is [`Self::unbound`] ("never bound"),
  not `needs_rebind` ("the whole is not associated yet"); once the latter is true nothing
  would be applied, which is just another way to write "all parameters lost".
- Merge per root instead of replacing wholesale: roots the client did not send must keep
  the current analysis/projection; derived arrays (`pitch_orig` / `dyn_orig` /
  `tension_orig`) are never overwritten from editable state.
- The archive is a complete snapshot: here `extra_params` is replaced wholesale (not
  three-state merged): the archive describes "all track settings at that moment", and a
  missing key means that key was never set. The delete intent travels with the snapshot,
  so that the following `merge_params` can apply it to the online state.
- T2: derived arrays do not come from here; they belong to the baseline layer, and the
  restore path is handled by `publish_baseline` / `install_baseline_locked`.
- The archive carries only authority, but the timeline needs display arrays. The v5 payload
  has no curve arrays; the authority is the only fact. If they are not laid out here, after
  a cold restore the curves on the timeline are empty: the user sees "project opened, the
  lines I drew are all gone", even though not a single run is missing from the authority.
  - Why use the entry's own baseline: the entry in `merged` comes from the host timeline
    (with analysis results); only what `compose_root_view` computes from it is the
    **absolute pitch**, the same one the piano roll reads. Computing with an empty baseline
    would give arrays holding only sentinel values, which downstream reads as "the user
    erased these lines".
  - Why existing arrays are not overwritten: a non-empty array means this merge already
    supplied **newer** facts (the curve the client just submitted); the authority is only
    its shadow from the previous round.
- Per-clip plug-in properties the host cannot express must be re-seeded at the **common
  projection entry**; otherwise the next whole rebuild of `ensure_loaded` washes them away
  (colour disappears, formant morph stops working). `clip_local` is not an admission
  condition for the syllable cache; the two kinds of fields are seeded independently.

## `apply_midi_settings`

Seeds the persisted MIDI role / audition settings into the whole timeline. Why it must
share an entry with the syllable cache: both are "plug-in private, not expressible by the
host, must be re-seeded on every rebuild" per-clip states. Writing them separately
guarantees that one path forgets: the gap for MIDI roles was exactly "convert to pitch
reference block, the next refresh turns it back into a MIDI take".

## `apply_midi_take_settings`

The clip-level default only applies to the **active take**: it means "the default source of
this clip", not "the source of every take in this clip" (sibling takes of a multi-take
item each have their own content, and the user's choices for them go through take-level
keys). The patch semantics: the private table only decides "is it a source" and the rule,
and does not overwrite other take fields.

## `apply_take_syllables`

An empty span list is not a cache: the analysis commit gate (where the session lands
syllable results) defines "no span detected" as "keep the existing cache", so an empty
result is never cacheable. Archives from old builds may hold an empty copy; applying it to
a take would wipe a non-empty result the new session just analysed, until the next
analysis. Skip it.

The cache in the archive is the authoritative copy across rebuilds; what an ARA rebuild
inherits from the old take may be an older round. When the stable key exists, the archive
wins, to avoid going backwards.

## `capture_take_syllables`

Collects syllable analyses already present on the current timeline into the archive table.

Why collect before saving: analysis commands write the take fields of `session.timeline`,
while `EditState` is another authoritative copy. Seeding only on restore would not bring
new results into the next `getState` / ARA archive; collecting once before saving keeps
the two containers from diverging.

Why validate here: this method is called by the save path; a bad span entering the archive
would make the next `getState` reject the whole state, which is a failed save. Filtering
per entry is far safer than dropping everything, and the analysis side writes valid spans
anyway.

The criteria are the same, entry by entry, as in `validate_take_syllables`: the loop here
is its mirror and the two rules must not drift. With the earlier `windows(2).all(...)`,
empty and single-element lists have no windows, so `all` is vacuously true: an empty span
list (the shape the analysis commit gate says to "keep the existing cache" for) and an
invalid single span were accepted into the archive. The latter is worse: `validate` rejects
the whole state on the restore path, so one save could never be read back.

## `prune_take_syllables` / `prune_take_syllable_clips`

When saving, the host already gave the clip set allowed this time; pruning takes again here
prevents old caches growing with the project after a take is deleted, and prevents applying
an old take's analysis to a new take. `prune_take_syllable_clips` prunes by the clip id set
this component is allowed.

## `EditState::STATE_VERSION`

The **only** plug-in state version this build recognizes.

Why it could go back to 1: this payload is read and written only by the VST3 / ARA plug-in,
and the VST edition has **never been released** to end users (it only ran on developer
machines). The earlier ladder of 2/3/4/5/6/10/11 and the migrations
`migrate_legacy_params_to_authority` / `migrate_legacy_authority_edits` /
`migrate_legacy_gaps` existed only to read back old archives that had circulated; without
end users there are no archives to stay compatible with. Keeping them would only turn "how
many generations does the current format have" into a question nobody can answer.

Boundary: the standalone app is unaffected. The app's project file is `ProjectFile` (v6),
**not the same format** as this payload; the kernel's `TimelineState` /
`TrackParamsState` must stay backward compatible (the app reads them too). See section
2.3.3 of the third-round plan.

Why 1 went to 2: generation 1 had two contradictory conventions at once: `encode` wrote
`STATE_VERSION` (= 1) while `restore` treated `version == 1` as the **old format** and
rejected it, so `restore(encode(s))` necessarily failed for any non-empty archive. The
caller of `encode` degraded the failure into an empty payload, and the host then wrote all
of the user's parameters as "no edits". That was exactly the user report "save once, the
parameter line rolls back once". It stayed unnoticed for a long time because the plug-in's
`cargo test` binary could not run to completion (see J1 in section 5.J of the fifth-round
plan); once that was fixed it showed up at once as 10 failures.

Why "bump the version" and not "remove 1 from the old-format list": generation 1 **had**
been written (early builds did), and its records have **no persistent identity** (indexed
by session track ordinal). After bumping to 2, old files are explicitly rejected with an
actionable reason instead of being restored by guessing ordinals; a wrong guess would hang
track A's curves on track B. The plug-in never shipped to end users, so "no migration" is
allowed.

The syllable cache does not bump the generation: `take_syllables` defaults to empty and is
an **optional cache**; bumping would make already-written generation 2 payloads rejected
wholesale, while a missing cache at worst falls back to whole-segment / MIDI notes.

Why 4 went to 5: generation 4 was **bare JSON** with curves written as display arrays in
`params`: in a 96.5 second project three default arrays alone took 251 KB with not a single
user edit. Generation 5 wraps the payload in an `HFS5` container (deflate) and **writes only
the authority**. The reading side accepts v4 bare JSON as well (`adopt_legacy_curves` moves
the only user data into the authority), the writing side writes v5 only: a one-way
migration with no "dual write" intermediate state.

## `EditState::user_data_digest`

The **user data digest**: goes through the same stripping as [`Self::encode`] (all display
caches removed) but zeroes `revision`.

What it answers: "do these two states hold **the same user data**?". Undo replay, repeated
delivery of component state and archive merging all need that answer, and the digest used to
be that of `encode()`, whose payload **contains `revision`**, which we bump on every merge.

Why it was a real defect: one Ctrl+Z makes the host hand the same component state to
**every** instance (52 in the field). After the k-th instance merges, the online state's
`revision` is 108 while the payload says 107, so "does this payload differ from the online
state" is **always true** and "was this same payload already merged" **always false**. The
result was that every `setState` was treated as an authoritative replay: 52 full merges
(each cloning the whole `EditState`, enumerating host items, recomposing every root track),
followed by 146 render invalidation requests. The user saw "the host hangs for a long
time".

Why `revision` is not removed from the encoding: it is part of the persisted format (old
archives use it to judge old vs new, and `merge` uses it for optimistic concurrency).
Zeroing only affects the question "are these two states the same user data", which is the
only use of this function.

Inside: `revision` is zeroed, not deleted: the field stays (the shape is identical to
`encode()`), it just no longer participates in "same user data". It does not go through
`state_codec::encode`: that container deflates a JSON that may be tens of KB while only a
deterministic byte string is needed here. `serde_json` object key order is deterministic
(`BTreeMap`), so the digest is stable.

## `archive_payload`

The **canonical archive payload**: the single stripping logic shared by [`Self::encode`]
and [`Self::user_data_digest`]. Why shared: two paths each with their own stripping rules
drift into "in the archive but not in the digest", while the whole value of the digest is
that it describes **exactly** the user data that will be stored.

- Why "no identity" entries are no longer rejected: this used to return `Err`, and its only
  caller `encode_archive` degraded the error into `Ok(Vec::new())`, so the host received an
  **empty archive** and wrote it into the project file. A single empty track (no region,
  therefore no identity) was enough to trigger it, and "has an empty track" is one of the
  most common project shapes. The contract should be **round-trip symmetric**:
  `restore(encode(s))` succeeds for any `s`. When that cannot be guaranteed, "refuse to
  write" is not conservative but betting the whole data on one record. Entries that cannot
  be bound are now carried by `unbound`: data kept, not applied, not put in `bindings`.
- Single version: content no longer decides the version number; there is one format and
  one reading path.
- The archive carries only authority. There is one copy of curves (`authority`, sparse runs
  in project time). The display arrays in `params` are a **derived cache**: if written, they
  would be read back as "user edits", which is the source of "save once, the parameter line
  rolls back once".
- Why it no longer distinguishes whether the authority exists: earlier, curves were cleared
  only when `authority` was non-empty, because "with an empty authority the display array
  is the only copy of the data". That check put **migration** into the write path, with the
  result that the three default arrays of an unedited project were written into the archive
  in full (251 KB in a 96.5 second project, with no user edit). Migration now happens on the
  reading side (`adopt_legacy_curves`): moved into the authority on read, only the
  authority on write.
- Before storing, user curves that exist **only in display arrays** are moved into the
  authority: `merge_params` is the entry through which clients submit curves and it writes
  `params`; `authority` may still be empty. Dropping the arrays would mean "a line the user
  drew vanishes after one save". After moving, the curves become sparse runs: the size is
  decided by the **amount of editing**, no longer by the project length.
- Look again after moving: `absorb_display_only_curves` has just folded a batch of display
  arrays into runs, so those roots **already** have an authority now; their analysis
  baseline must be kept (see `persisted_params`).
- Root presence is kept (an empty track must still be recognizable) and all curves are
  cleared. The root map is authoritative for block edits; `params` is only a view cache.

## `normalize_midi_keys`

Normalizes the keys of the pitch source / preview tables to the **bare host identity**.

Why: an early version's write entry used editor-timeline ids (with the
`hfs-ui-{pid}-{n}-` prefix) as keys, while the read entry used the bare document-timeline
id, so the same setting was written into another key space and "convert to pitch reference
block" fell back after the next refresh. The fix lives in the key constructor, but old keys
**already written into archives** still have the prefixed shape: normalizing once at load
time keeps the user's historic choices from vanishing.

## `migrate_legacy_pitch_source_tables`

Folds `midi_roles` + `midi_pitch_references` of old archives into the source table. Worth
writing because they are settings the user picked by hand: the old version stored "role +
flatten mode", the new one stores "source + mask". Without migration every existing project
would lose its sources on opening. Migration happens once: the old fields are
`skip_serializing` and disappear once written.

## `adopt_legacy_curves`

Moves user curves that exist only as display arrays in an old payload into the authority.

Why they must be moved: v4 archives stored user curves in `params.pitch_edit` /
`tension_edit` / `extra_curves`. v5 writes only `authority`. Without moving, a user who
opens an old project and saves once loses the hand-drawn line forever: the **only copy**
is in this array.

When it does not move:

- `authority` is non-empty: the curves are only its view cache; moving would write the same
  edit twice;
- frame rate mismatch: an array index is a project position only when "one frame =
  `frame_period_ms`" holds; a different frame rate means the payload came from another
  build, and guessing positions is worse than dropping. A log line is written and the
  whole restore is not blocked.

Why per root: the authority is organized by root (track), and a root "without identity" is
moved as well: its data is kept and not applied (see the `unbound` handling in `restore`),
but at least it is not silently erased on save.

The reading side must not reject the whole project because one curve cannot be moved: log
one line and continue.

## `absorb_display_only_curves`

Moves user curves that exist only in display arrays in `params` into the authority
(idempotent). Only when the authority is empty: a non-empty authority means the curves are
already its view cache, and moving again would write the same edit twice. After moving,
`params` stays unchanged: the reading side still needs it to materialize the view, and the
writing side drops the arrays right afterwards.

Why the criterion must be per root, not per payload: "the authority is empty" is a
**per-root** fact. When one track has already had a line drawn and another has just
submitted a display array through `merge_params`, a whole-payload criterion would skip the
second one, and its curve is then dropped by the writing side. On a real machine that was
"drawing on one track is fine, the second track loses its line".

Why a failure is reported on save: `encode`'s caller degrades errors into an empty
payload, but "cannot be moved in" means the curve exists **only** in the display array and
the writing side holds only the authority. Silently dropping a curve is far worse than
reporting "parameter frames over budget".

## `EditState::restore`

Restore advances the optimistic-concurrency revision to prevent an old GUI from overwriting
the host undo/restore again.

- Why "saved by a newer build" and "corrupt" are told apart: both used to report the same
  `unsupported state version`, so the user saw "all edits gone" without knowing why. A
  version higher than this build now says explicitly "saved by a newer plug-in", so the
  reader knows to upgrade instead of assuming the file is broken.
- Single version, no migration: any other generation is rejected, and the message says why
  there is no migration; what the user (developer) sees is an actionable sentence, not a
  serde error or silently dropped data.
- v4 is the exception, and only on the reading side: v4 is a project file that **has
  already been written** (bare JSON, curves in `params`). It needs no "generation
  migration", only `adopt_legacy_curves` to move the only copy of user data into the
  authority. What is written out is always v5.
- v4 curves have only one copy: once moved into the authority the arrays in `params` are
  only a cache and the next `encode` drops them. This is the only moment of "read old,
  write new".
- Repair on load: historic archives may carry in-layer overlaps (old versions could write
  them). `sanitize` has already run above: invalid runs are dropped and overlaps
  normalized, so what is read back is a valid authority.
- Why degrade per entry and not reject the whole: here any record without identity used to
  be an `Err`, and both restore channels handled that error with "do not restore
  anything": the ARA archive path only `log::error!`ed and then `return Ok(())` (the host
  believes it succeeded), while the VST3 `setState` path propagated the error (the whole
  component state fails). Either ending is "all of the user's parameters return to
  defaults". Now an entry without identity goes to `unbound` and the others proceed. Their
  **data is not lost** (it stays in `params` / `tracks` and is written back unchanged in
  the next archive); it is just **not applied**: guessing ownership by session ordinal is
  explicitly forbidden (see the cold-restore branch of `reconcile`), and "keep but do not
  guess" holds that red line without burying the whole payload with it.

## `mod budget_tests`

Archive size is proportional to the **amount of editing**, independent of project length.

Why the three budgets must be asserted: the old payload held three default arrays of 19,300
samples that took 251 KB (a 96.5 second project). Without a budget it will certainly grow
back: nobody stops a change that "also stores some cache while at it". With the budget as an
assertion, the moment it is crossed there is a failing test pointing at it.
