# types.rs

Source: `backend/hifishifter-plugin/src/render/extension/types.rs`

Value types around `ExtensionOwner`: geometry cache, binding readings, scope, host audio
readings, run mode and capture verdicts.

## `BindingReport`

Why a fingerprint: "2 regions against 1 candidate item" is a **structural mismatch on a
folder parent track**; as long as the host project does not change it never matches. An
unconditional log replayed it at 10 Hz with the UI timer: in a 2026-10-12 measurement one
35-minute run wrote 16,769 lines and filled all three 8 MB rotation files. An identical
fingerprint means "no new information" and is not logged.

Why it does not hold the geometry itself: geometry can differ slightly on every refresh
(host float readings), which would make the fingerprint always differ and defeat
deduplication. Only **identities and counts** are kept: which regions were assigned, which
bound, which did not bind, and how many candidates there were.

## `BINDING_NO_UNIQUE_ITEM` / `BINDING_GEOMETRY_INCOMPATIBLE`

Still constants because the wording appears in logs and the UI, so the point of origin and
the reporter see the same text. But **classification no longer relies on these strings**:
whether to back off is decided by the `GeometryFailure` variant, so changing a wording can no
longer silently disable backoff, which was exactly the failure mode of the earlier substring
match.

## `BINDING_AWAITING_HOST_AUDIO`

Its own wording because it differs from the two above in **who holds the next step**: those
two mean "the host project structure prevents binding" (the user must touch the project),
this one means "we deliberately stopped and wait for the host to complete the facts". Mixing
them would make users think the plugin is broken when it is just waiting for an enumeration.

## `GeometryFailure`

Why a type and not a string: this failure feeds a single decision, whether to back off
re-enumeration. That decision used to substring-match the error text, so "changing a wording"
could silently stall backoff, or back off on a state change, with no compile-time signal.
Now "is it structural" lives in the variant and the wording is only for display.

`is_structural`: only the structural class deserves backoff, since it is a reading that is
"identical after ten thousand retries". Authorization revoked, document closed and extension
interface gone are **state changes** that either self-heal soon or are already terminal;
backing off for them only slows recovery.

## `unique_geometry_for_region`

The criterion changed from "all four geometry values equal" to "containment, then
disambiguation, then smallest span".

The ARA side has no explicit region-to-item edge (see `LOST_FIELDS` in
`hifishifter_ara::mapping`): `parent(2)` covers only the FX's own take, the source
persistentID is shared by several items, and name / track index must not be used to guess
associations by existing discipline. So only **geometry** can be compared, and all later host
write-backs locate the item along this edge; a wrong guess writes into another item.

The old criterion required start, length, source start and rate to be all equal and unique.
For **loop-extended** items it is always false: the host gives several regions per loop
repetition, while the item's `D_LENGTH` is the whole span. None of those regions could be
bound, write-back reported `no unique directly bound host take`, and the authorization table
did not have them either (after reopening the project that clip was silent).

Current three-level criterion:

1. **Containment**: the region's playback interval must lie inside the item's.
2. **Disambiguate only when there are several items**: first by rate (`durMod / durPlay` vs
   `D_PLAYRATE`), then by in-source start. Each filter is trusted only when its result is
   non-empty: they answer "which of these items" and **with a single candidate the question
   does not exist**.
3. **Smallest span**: the item with the smallest span; equal spans take the smallest start;
   still equal means ambiguous and not bound.

Why step 2 must first ask "how many": of the N regions of a looped item only the first has
`startInModificationTime` matching the item's `source_start_sec`. An unconditional in-source
start filter would judge regions 2..N as "not matching", which was the denominator of the old
implementation. With a single candidate any filter is superfluous: there is no other item to
compete.

`preferred` is disambiguation, not relaxation. It is the item GUID this region was bound to
**last time**. Copy/paste safety copies and several items of the same material give several
compatible candidates, and a purely geometric criterion would jump between them. It is
trusted if and only if exactly one candidate has the GUID of the last binding. This is
**stability**, not guessing: the last binding itself came from a unique match, so keeping it
does not point write-back at a new object.

The tolerance is shared with the assembler: `CONTAINMENT_EPS_SEC` is also used by
`hifishifter_kernel::editor::assembly::region_belongs_to`. If binding and assembly answered
"is it inside" differently, "drawn but cannot be dragged" would return.

## `PreparedVersion`

The render cache key: a skip of recomputation is allowed only when all five components are
unchanged.

Why the fourth component is **this instance's** assignment version rather than the document
scope version: the number of ARA2 instances is decided by the host and grows with the number
of playback regions (REAPER makes one instance per region, so a single track with 52 items
gives 53 instances). "This instance's assignment changed" is an **instance-level** fact: using
a document-level counter, any one instance's assignment jitter would mismatch the cache keys
of the other 51 instances, and each would re-run a whole neural synthesis although not a byte
of input changed. In the field this looked like "an idle project re-rendering continuously at
4-30 Hz, 116 log lines per second".

It now reads `ExtensionOwner::assignment_revision`, advanced only by the instance's own
observer. Document-level changes still exist (`scope_revision`) but only serve readers with
**union semantics** (workspace / geometry / inventory).

## `PreparedVersion::deciding_component`

Why worth a function: "rendered another round" cannot answer "why". Of the five components,
an `epoch` change means the host changed render facts (normal), an `assignment` change is
assignment jitter (can wait), and repeated `model`/`edit` changes without user action are
self-excitation. Writing this single word to the log means the next similar report need not
be reverse-engineered from 8 MiB of log (in the field there was only the single atomic
reading `dirty_reason`).

## `RepeatRenderGate`

I8: self-excitation must be detectable and stoppable.

Why it must exist: in the field's closed loop the input of every render round "really did
change" (curve length / content jittering), so any gate based on "input unchanged" never
fires. The only thing that recognizes it is the same version number appearing repeatedly:
the version is a tuple of five counters plus a region key list and changes only when something
truly changed. If it changes repeatedly **without user action**, that is self-excitation, not
a content update.

Why a window and not a pure count: real continuous editing (every frame of a slider drag)
also produces consecutive distinct versions, and all of them must pass: their version
numbers all differ, so the gate is always `Proceed` for them. Only "the same version number
rendered repeatedly within a short window" is counted, and physically that can only come from
self-excitation (the same input cannot produce two different products; a recomputed product
is byte-identical).

What happens when it triggers: later requeues are suppressed (`prepare_job` returns success
directly and the dirty bit is cleared) until **any one** of
`model / edit / epoch / assignment / keys` really changes, which is exactly when the user did
something or the host supplied the input.

## `REPEAT_RENDER_WINDOW` / `REPEAT_RENDER_LIMIT`

A version is normally rendered once; even "publish failed, requeue, publish again" yields
only two or three. The field showed 4.5 per second, which reaches 36 within 8 seconds, far
over the threshold. 8 seconds is chosen so that high-frequency real edits such as "the user
holds an arrow key to fine-tune" (the version changes every frame, so the count stays 1) are
not affected at all.

## `HostAudioState`

Why not a boolean "has audio": the user can be in two completely different situations with
different handling. A plugin on a folder parent track is a **usage problem** and needs
concrete guidance (REAPER manages ARA plugins per track); ordinary waiting is the host not
having assigned regions yet and only needs "waiting". Collapsed into one boolean the frontend
could only show a generic hint that is accurate for nobody, and the symptom "tracks and items
visible, draggable, but no content" is very misleading.

Wording red line: do not state "the ARA spec does not support cross-track". The ARA 2.0
specification **allows** one instance to serve several region sequences; it is **REAPER that
chooses to manage ARA instances per track**. A wrong explanation would steer future feasible
improvements off course.

### `Connecting`

Kept apart from `AwaitingRegions` / `AwaitingBinding`: during loading the UI should say
"connecting k/n", not an endless "waiting for host audio". The facts differ: this state is
the **host still creating instances** (REAPER builds one per playback region, 52 in the
reference project); `AwaitingRegions` means instances are all there but not one region was
given; `AwaitingBinding` means regions arrived and we have not solved the binding yet. One
sentence for all would make a normal 3.6 s load look like a real fault.

### `UnmatchedRegions`

Kept apart from `FolderParentWithoutRegions`: both have the same user-visible symptom (clips
empty, draggable, no content) but different facts. That state is "not one region obtained"
(the host has not assigned, or the FX is on a folder parent track); this one is "obtained,
but a unique geometric match fails" (an FX on a folder parent gets the whole group of regions,
while the candidate item count is lower than the region count, or geometry is unequal).
Conflating them makes the hint inaccurate.

It must be visible to the user: this reading used to exist **only in logs**, and in the
spammy two lines (see `BindingReport`). The UI had no counterpart: an empty timeline with no
explanation. Wired into the status chain, the logs can be quiet and the user gets **one
readable explanation**.

### `AwaitingBinding`

Kept apart from `UnmatchedRegions`: same UI symptom (clips without content), opposite
handling. This state is **deferred** (the next geometry solve will fill it in); that one is
**does not match** (the solve ran, covered the whole current assignment and nothing
succeeded). Calling deferred "unmatched" makes the user change something unrelated; calling
"unmatched" deferred makes the user wait forever for a result that will not come.

It did not exist before: the old classification had only "obtained but none bound means
unmatched", and "not solved yet" and "solve failed" were both `(0, 0)` in the reading (see
the `unwrap_or((0, 0))` in `host_geometry_readout`), so a **normal intermediate state** of
the loading window was reported as a fault.

### `RegionRejected`

Kept apart from `AwaitingRegions`: "waiting" suggests continuing to wait, while this state
says "the plugin itself refused, waiting will not help". Mixing them would show an actionable
fault as endless waiting; the only thing the user can do is reload the plugin and they would
not know why.

After T4/T5 were fixed it should never appear: after cross-document claiming plus forced
destruction, `create_playback_region` no longer fails because of leftover identities. When it
does appear, `DocumentSession::region_rejections` carries the first reason.

### `RestoreUnresolved`

Kept apart from `Ready`: here the audio path is fine (the timeline appears and playback has
sound), only parameters/curves stay at the last successful merge. The user does not see "no
sound" but "settings did not come back", and that used to be a single `log::warn!`, entirely
invisible in the UI.

### `NotBound`

This instance has no usable ARA renderer / document binding at all. It must be its own state:
"waiting for the host to assign regions" suggests "keep waiting and it comes"; this state
means the bind failed, the document controller is missing or an old document still occupies
the instance, so waiting will not help and the only action is reloading the plugin. The UI
used to keep the last `awaiting_regions` and show a terminal state as endless waiting.

**Warning: currently there is no producer.** All call sites of `classify_host_audio` are on
paths where "some document is being refreshed", so it can never obtain the fact "this
instance has no document at all". Producing it requires answering a product question first:
**the Capture shape has no document by nature**, and classifying "no document" as `NotBound`
would tell Capture users "the plugin is not bound to an ARA document", which is misleading.
The correct criterion is "this host should have provided ARA but did not bind it", which
needs evidence from the `IHostApplication` side. The frontend (`isNotBound` in `hostAudio.ts`
and `HostAudioNotice`) is already built for this state, so the definition is **kept** instead
of deleted; once a producer lands only wiring is needed.

## `ScopeSource`

Why the source is carried too: "the host gave nothing" and "the host gave an empty set" look
identical in the UI but need opposite handling. The former is **deferred** (the next callback
will fill it in), the latter is **truly empty** (the project really has no region). Returning
just a set forces callers to guess, which was one cause of "after reopening a project the UI
stays on waiting for host audio without any actionable hint".

## `HostAudioFacts`

Why one struct rather than six positional parameters: the classification criteria were added
and removed repeatedly over several rounds, and every added positional parameter silently
misordered **all** call sites (including fifteen unit tests). A named struct makes "which fact
does this branch use" readable at the call site and keeps the classification a pure function.

Why `Option` rather than "a number unwrapped from the cache": `None` and `0` mean opposite
things here. `0` is "the host really gave none", `None` is "unreadable this round".
Collapsing the latter into the former reports a read failure as a real conclusion, which is
exactly how the UI line "does not match" came about.

`assigned` is how many the host **really** assigned, independent of geometry solving; it
holds even when the solve cache is absent.

## `HostAudioReading`

Why `at` and `facts` are carried together: "reading stalled" and "reading says waiting" have
the same shape in the UI: the former is the plugin not running, the latter the host not
having delivered yet. Without a write time `host_audio` can never prove it is fresh; without
the facts, investigation has to read the source and guess "why this state".

## `classify_host_audio`

Why both the region counts and `claimed` are needed: `claimed` comes from the **inventory
side** (who claimed the item), the region counts from the **binding side** (solve result).
The fact "assigned but none bound" exists only on the binding side, and it is exactly the
cause of clips vanishing on a folder parent track.

A MIDI item is not an "item waiting for audio". ARA 2.0 has no MIDI, so a MIDI item never
gets a region; counting it in `item_count - claimed_items` would let **one MIDI item lock the
whole document in `AwaitingRegions`**:

- MIDI item unclaimed, so claimed=0, so AwaitingRegions, so the document is not published;
- the host will not assign a region to the audio item, so claimed stays 0 (self-lock).

The field (2026-12-01 01:40) had exactly this shape: after `1 track, 1 item, 0 claimed`, ten
seconds of red text; in a project with 7 MIDI items plus 1 audio item, `8 item(s), 1
claimed` still reported "7 still waiting". So the waiting amount is computed on **audio
items** only; a MIDI-only project is directly Ready (its silence is the expected result, see
`RenderOutcome::Silence`).

Without a host item inventory these criteria have no verifiable facts: ARA-only hosts
(Studio One / Cubase / Logic ...) provide no native item inventory, so `items == 0` while the
region count is still above 0. If the criteria went on, "regions but no inventory" would be
read as "regions, not bound", and every ARA-only project would show a false fault banner.
"Still waiting" on such hosts is given by the ARA-side in-flight count (the
`media_in_flight_items` upward adjustment in `decorate_host_audio`); this classification
only covers hosts with an inventory.

Ready zeroes `waiting_items`: Ready means "no waiting the user must act on"; if it carried a
non-zero waiting too, every Ready payload to the frontend would carry a "N still waiting"
line.

Any binding means the path works. It is not "all must be bound": the host may have items
that never get a region (not on an ARA track, disabled, offline...). Requiring "all claimed"
would pin such projects in `AwaitingRegions` forever, with a red line again after 10
seconds, which was the very symptom that round eliminated. The number still unbound is
reported honestly in `waiting_items`.

Regions obtained but none bound has three causes with opposite handling, which must be kept
apart: the solve ran and covered the current assignment with zero result (`UnmatchedRegions`),
instances are still arriving (`Connecting`), or everything arrived and we have not solved
yet (`AwaitingBinding`, deferred, not a fault).

## `InstanceMode`

Why an explicit mode rather than "a pile of booleans": the question is asked on the audio
thread (`audio_process_inner`, once per block) and so must be evaluable **lock-free**, while
facts such as "was it ever bound" and "is the binding window closed" each live elsewhere and
may each take locks. Collapsing the conclusion into one atomic reading means the audio
thread only reads it and the decision points do not scatter.

Why `Undetermined` is a first-class state: ARA binding **may** happen before `setActive`,
and this plugin already exists at `initialize`. Asserting "the host does not give us ARA"
before the window closes is **early**; most ARA-capable hosts complete binding during that
time. Treating "not bound" directly as "ARA-only" was the same root cause that the
`bound_once` wording branches had to deal with.

## `CaptureOutput`

Why one value rather than several booleans: "what do I hear when there is no material" is
the only external behavior of this path, and used to be scattered over the early exits of
`capture_stage` and the later branches in `vst3`. As one value each branch can be asserted
individually, and "silence" keeps only one meaning ("there really is no material").

`Untouched` covers two situations: instances bound to an ARA document (material authorized by
ARA), and instances whose shape is not yet settled with **no** material. The latter is
deliberate: the host may be about to bind ARA, and "do not touch the output if not recording"
is an existing contract (see `an_unarmed_capture_path_leaves_the_snapshot_output_alone`).

### Removed tier

A tier used to mean "a published processed result exists, but it belongs to the **previous**
take". It was removed because it violated I-2 (one playback has one content source): its
product was `SnapshotSource::Processed`, reading `snapshots[index]`, that is **the previous
material**. After a take switch, playing it covers the new performance with the old
recording, and the user would take it as "my edit took effect".

It existed because `promote()` calls `bump_revision()`, so at the moment of a take switch
`processed_ready()` immediately became false and the gap fell to passthrough of the host
signal. That gap is now covered by `Raw`: `sync_raw_tape()` publishes the current take's raw
capture **synchronously** on the same path as promote, so the gap plays "this take's content,
just not processed yet": same source, same take, explainable.

### `PendingSynthesis`

Kept apart from `PassThrough`: the output content is the same (both pass the host signal)
but the meaning differs. `PassThrough` is "no material yet, the plugin stays transparent";
this tier is "material exists but the processed result has not been computed yet". The user
hears the host signal in both cases, but the former is a normal state and the latter is
**a result that should exist and does not**. Previously both shared one name, so "synthesis
was never scheduled" was invisible in the UI (a report only showed "host signal").

### `as_str`

"Which version am I hearing now" is something the user **cannot judge alone**: the processed
result, the raw recording and the host signal can all sound plausible, and the difference
between them is exactly "did my edit take effect". Reporting the arbitration verdict to the UI
means the user need not guess.

## `BlockEvidence`

Why it is passed within the same callback: gating (clear on stop), output arbitration
(passthrough / processed result) and capture (lookbehind) must see the **same block**. They
used to read the instance-level `position_advancing` / `host_playing` separately, and another
process stream or another thread could overwrite the conclusion between two reads. The value
is computed by `capture_observe` and handed unchanged to `capture_stage` and the recorder.

Fields worth recording:

- `project_position` is kept apart from `position`: on a pinned input stream they differ.
  `position` is the tape frame number (from 0), `project_position` is where that frame sits
  in the project (a clip at 28.000 s gives 1 344 000). Sharing one number plays "the first N
  seconds as passthrough and only the later part sounds".
- `anchor_absence` is needed by output arbitration because "no position" has two kinds: not
  computed yet (a defect) versus by design (digital silence / too-short 128-frame block). The
  passthrough of the former should alarm, the latter is the only correct output. Collapsed
  into one `false`, the field would see a string of WARNs that look like an old defect.
- `start_window`: the front part of the window may be silent; clearing it by
  `allow_output == false` makes content appearing a zero-to-content step (a click). The window
  itself is evidence that "the host just started playing", so output should be continuous
  while it is open.
- `cycle_wrap` is needed by declick: a wrap moves the position "backwards" to the loop start,
  while `read_position_jump` judges "the difference between this block's start and the
  previous block's end". Without excluding wraps every loop would be judged a jump and get an
  extra seam fade, audible as one extra click at the start of every loop.
- `repeated_nonzero` is needed by gating: when `start_window` lets silence through, FL's
  repeated delivery of content on stop must not be let through with it; this is the only
  evidence that tells them apart.
- `position_trusted` is needed by output arbitration too: the absolute-domain pre-roll block
  during `PendingAbsolute` is neither "this pass's body" nor "the previous take"; it should
  only listen to the input and must not be treated as a publishable position.
