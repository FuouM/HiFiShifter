# mapping.rs

Source: `backend/hifishifter-ara/src/mapping.rs`

Maps the ARA document model to the kernel's real `TimelineState` (not a shadow structure). It is
the productised version of the mapping verified by probe Task 3. The only functional difference
from the probe: `AraPlaybackRegion` carries `region_sequence_index`, matching the sequence
argument of the real ARA `createPlaybackRegion`. With it, ownership follows it; without it, the
mapping falls back to splitting by the declared region count of each sequence (the Task 1 dump
lacked that edge, so the probe had to do that). Inputs ARA cannot express are always degraded
**explicitly** (see `LOST_FIELDS`); defaults are never filled in silently.

## `AraRegionSequence`

Why there is no persistentID field: `ARARegionSequenceProperties` has only name / orderIndex /
musicalContextRef / color (`ARAInterface.h:775-793`), **no** persistentID. The sequence identity
comes from the host model-ref key, passed in by `ModelHandle` through `MappingIdentities`.

### `AraRegionSequence::color`

The host sequence colour (`#rrggbb`). `ARARegionSequenceProperties::color` exists since the ARA
2.0 draft (`ARAInterface.h:793`), and the track colour is a meaningful visual identity the user
set in the host. It used to be parsed and then dropped, so every plugin track had the default
colour and tracks could not be told apart in multi-track projects.

## `AraPlaybackRegion::sequence_model_ref`

The host region sequence handle (raw address of `ARARegionSequenceRef`).

`region_sequence_index` is a **flat positional index**. When the host destroys a sequence and
creates another, the new sequence gets a new slot and key while surviving regions still carry the
old index. Positional ownership would split one batch of clips over two track ids (the user sees
an extra track after a split). The handle is stable within a document, so resolving through it
pins each region back to its real sequence.

## `LostField`

The inputs ARA's playback transformation / region structure **cannot express** but rendering
needs.

Each item is read back from the host, read-only, **when a native host extension exists**:

| Field | Where it is recovered |
|---|---|
| `LostField::Reversed` | `project_host_take_facts_locked` (direction bit of `PCM_Source_GetSectionInfo`) |
| `LostField::FadeShapeAndCurvature` | `project_ui_fades_locked` (`D_FADE*DIR` / `_NEW`) |
| `LostField::FadeLength` | `project_ui_fades_locked` (`D_FADE*LEN`) |
| `LostField::LoopSource` | `project_host_take_facts_locked` (item-level `B_LOOPSRC`) |
| `LostField::ItemGain` | `display_item_gain` (`D_VOL`) |
| `LostField::TempoMap` | `Tempo` / `BarSignatures` content of the host ARA musical context (`read_host_musical_content`); falls back to the single tempo of the VST3 `ProcessContext` when unreadable |
| `LostField::SourceFileFingerprint` | `Clip::source_file_fingerprint` (host file name + content version) |

How the tempo map is recovered: `create_musical_context` and `update_musical_context_content`
call `read_host_musical_content` to read the host `Tempo` / `BarSignatures` and store them in
`DocumentSession::host_tempo_map`. The projection
(`project_plugin_musical_context_locked`) takes the host BPM and meter at the **position** of each
scale point instead of one value for the whole song. The map is also part of the projection
cache key, so a host tempo change rebuilds the grid immediately. When no content is readable it
falls back to the single tempo of `ProcessContext` (`host_meter`), as before. Seconds-domain
conversion is unaffected: curve bases are stored in source coordinates, independent of tempo.

Key qualification: every recovery point in the table is a **native extension**. ARA 2.x itself has
no concept of direction bit, loop source, channel mode or item gain (`ARAPlaybackRegion` gives
only four geometry spans, `isTimestretchEnabled` and two content-based fade booleans). On hosts
that offer **only ARA** (Studio One / Cubase / Nuendo / Logic ...), none of the rows can be
recovered: the plugin renders with safe defaults (forward / no loop / channel mode 0 / no item
gain) instead of receiving wrong values. This is not "not implemented yet"; the concepts do not
exist in that host. An earlier comment said everything was recovered and no longer lost, which
was inaccurate for ARA-only backends.

Why the list is kept: it is an **auditable boundary declaration**. Any input that ARA cannot
supply and that must be asked of the host should be registered here first, and only then decide
whether it enters the render cache key (`PreparedVersion`). It is also the single source for
"which features inherently depend on native extensions": the frontend uses it to mark the
matching controls read-only on ARA-only hosts.

### `LostField::TempoMap`

Why it stays in the table: it is **not** a field ARA cannot express. `Tempo` / `BarSignatures` are
first-class ARA 2.0 content types and the plugin really reads them (`read_host_musical_content`).
It stays for the table's other purpose: the source of "which inputs depend on host extensions".
The tempo map depends on **content reading** (another host extension) and, like direction bit
and loop source, degrades if the host does not provide it, so it is registered too; only the
recovery point differs.

## `resolve_project_rate`

Why it is needed: when source and project sample rates differ, the host converts
`durationInModificationTime` at the **project** rate (measured on Cubase 15: a 48 kHz / 1526332
frame source in a 44.1 kHz project gives `durationMod = durationPlay = 34.610703`, and
34.610703 x 44100 equals the source frame count exactly). If the mapping treated the modification
duration as seconds at the **source** rate, it would ask for 8.2% more material and
`playback_rate` would stay exactly 1; the user hears "ARA is inconsistent before and after".

ARA itself cannot supply this rate: `ARADocumentProperties` has only `structSize` and `name`
(`ARAInterface.h:670-682`), and the only `sampleRate` in the whole SDK is on
`ARAAudioSourceProperties` (`:856`), which is the **source** rate. The only authoritative source
is the ARA companion API: on the plugin side that is `ProcessSetup::sampleRate` from VST3
`setupProcessing`.

Why there is no "derivation" step: there used to be one, `sampleCount / durationMod`; it was
removed because it is mathematically **unidentifiable**:

```text
source span (source s) = durPlay x playback_rate
                       = durPlay x (durMod / durPlay) x (D / sr)
                       = durMod x D / sr = sampleCount / sr      <- independent of D, an identity
```

A whole region with source rate != project rate and a trimmed region produce **exactly the same
data**; no criterion can tell them apart. Real counter-example: the REAPER fixture at 44100 Hz /
88200 frames with a 0.5 s region. The derivation gave 176400 Hz and enlarged the source window 4x,
and the parameter curve anchors shifted with it. No correction (fall back to clamping the window,
keeping pitch) is better than a false signal that enlarges untrimmed material fourfold.

## `ModificationTimeDomain`

Which sample rate the host's "modification time" seconds are based on.

Why it must be modelled explicitly: ARA 2.0 only says "seconds", but two measured hosts give two
different seconds. Cubase 15 converts at the **project** rate (`durationMod x projectRate ==
sampleCount`); REAPER converts at the **source** rate (`durationMod x sourceRate == sampleCount`,
and `startMod` equals the take's `SOFFS` bit for bit). One implicit convention that tries to
serve both shifts one of the hosts by 8.8% overall, and the symptom ("later material
disappears" / "everything 8.8% fast") looks in the log exactly like "the material really is that
long".

Why the start is more dangerous than the end: the end goes through `durationPlay x
playback_rate`, a product that holds in both domains (see the derivation in
`region_playback_rate`). The start has no such protection: a wrong domain scales a correct source
second by 8.8%, which goes out of range, is dropped, and the clip disappears.

### `ModificationTimeDomain::scales_positions`

Whether the start / window position must be multiplied by `projectRate / sourceRate`.

Why `Unknown` takes the same path as `Project`: when the domain cannot be decided the historic
behaviour must not change. Removing the multiplication would shift the already fixed Cubase path
by 8.8% ("clip vanishes after split" would come back). The only difference between `Unknown` and
`Project` is the reading line in the log.

## `forced_time_domain`

Explicit override via `HFS_ARA_TIME_DOMAIN` (`source` / `project`; any other value means automatic
detection).

Why keep an escape hatch: when the domain detection is wrong the user-visible symptom is
"everything 8.8% fast or 8.8% late". An environment variable can correct that on the spot, with
no need to wait for a release.

## `drop_out_of_range_enabled`

`HFS_ARA_DROP_OUT_OF_RANGE=1` restores the historic "whole window out of range => skip the whole
region" behaviour.

Why keep the switch: "an out-of-range window only degrades one stretch of audio" (I9) changed the
**semantics of skipping**: the broken clip goes from "disappeared" to "present but silent". If on
some host this degradation makes real faults harder to notice (for example a whole track of
degenerate clips), going back to the old behaviour with one switch is faster than waiting for a
release.

## `domain_evidence`

Document-level domain evidence: `(source domain holds, project domain holds)`.

Both fingerprints use only **verifiable** quantities (source frame count / source duration / the
two sample rates), never the host name:

1. **Whole-source coverage**: when a region covers the whole source, `durationMod` times "the rate
   of its own domain" must equal the source frame count (Cubase 15: 34.610703 x 44100 = 1 526 332
   = sampleCount).
2. **Window inside the source**: the source-domain hypothesis requires `startMod + durationMod <=
   source duration`; the project-domain hypothesis requires `(startMod + durationMod) x
   projectRate / sourceRate <= source duration`. If both hold, there is no evidence; if only one
   holds, that one is the domain.

Why the second fingerprint is needed: in the reference project (52 short items) no item covers
the whole source, so the first fingerprint **never** holds. Item #47 has `startMod = 307.45`,
which under the project-domain hypothesis would land at 334.6 s, past the end of the 332.40 s
material. That fingerprint is what pins the domain to the source domain.

### Inside `domain_evidence`

Fingerprint 1: a single region covers the whole source. Fingerprint 2: the source window solved
by each hypothesis must lie inside the source.

## `resolve_modification_domain`

The document-wide "modification time" domain verdict. The criteria are the two verifiable
fingerprints of `domain_evidence`.

The order is fixed, strict first:

1. only the source domain holds => `ModificationTimeDomain::Source`;
2. only the project domain holds => `ModificationTimeDomain::Project`;
3. neither holds (short regions, no whole-source fingerprint) or they contradict each other =>
   `ModificationTimeDomain::Unknown`: keep the historic behaviour and **log one rate-limited
   line** with the four numbers, so the next host that matches neither fingerprint does not have
   to be reverse-engineered from "some clips disappeared".

Without regions the domain is not decided: without regions there is no "modification time", both
fingerprints necessarily fail, and the old implementation emitted an "undecidable" WARN for
**every** editor/view instance about a problem that does not exist. Quietly returning the
historic default is better.

Why the four numbers are logged: "undecidable" is not a conclusion; only the field readings can
answer "why". One bug report then shows which side went out of range (or whether both hold)
without needing a copy of the project.

## `region_playback_rate`

Playback rate of one region (source seconds / project seconds).

Why the duration ratio alone is not enough: `durationInModificationTime` and
`durationInPlaybackTime` live in the **same** domain, so their ratio only expresses "the stretch
the host computed itself" and **excludes** the difference between source and project rate. With
a 48 kHz source in a 44.1 kHz project and no host stretch the ratio is 1, while the true rate is
44100/48000: 31.7986 s of source content must fill 34.6107 s of project time. Without the
`project_rate / source_rate` term the material plays out at its own rate and the rest of the
project time stays empty, which is the "ARA is inconsistent before and after" experience.

Why the domain is passed in by the caller: the domain is a **document-level** fact and must be
decided once (see `resolve_modification_domain`). This function used to decide it per **region**
with the criterion "the region covers the whole source". In a project with 52 short items that
fingerprint never holds, so every region of the same document fell back to the project-domain
assumption, and rate and start were off by 8.8% together.

When the project rate is unavailable (`project_rate` is 0 / not finite) it does **not guess**: it
returns the host ratio unchanged and the caller takes the window-clamping degradation.

### In the source-domain branch

Why `host_ratio` is returned directly: durations are real seconds; a different sample rate is not
a stretch and one second is one second. The old formula gave 0.919 here, so `source_end =
source_start + tl_len x 0.919` cut the source window by 8.8%, and the pitch-preserving stretcher
then spread 2.136 s over 2.324 s, which the user hears as "8.8% slower overall, pitch unchanged".
The same 0.919 also made the frontend convert source frames at the project rate, so the playback
cursor led by 8.8% systematically (exactly 1.5 s at t = 17 s).

## `has_observed_time_stretch`

Whether any sample has a real playback rate different from 1, i.e. whether ARA really expresses a
stretch.

Why the two durations cannot be compared directly: when the host converts modification durations
at the project rate (see `resolve_project_rate`), the two durations are **equal** while the true
rate is not 1. On that path the duration comparison gives false, the caller takes "passthrough",
bypasses the kernel stretch, and the audio is wrong. So the same rate formula as in the mapping
layer is used here.

## `region_sequence_of`

Preferred: resolve by host handle. `sequence_model_ref` is stable within a document and is not
affected by "the host destroys a sequence and creates another". `region_sequence_index` is a flat
positional index; after a sequence rebuild it points surviving regions at a slot whose meaning
changed, which is exactly the origin of "after a split one batch of clips splits over two
tracks".

Why a count mismatch no longer fails the whole document: when the declared count does not match
the flat list, the code used to return `SequenceCountMismatch`, so the **whole document** mapping
failed and the plugin showed nothing. A host (non-REAPER especially) may fill neither
`playbackRegionCount` (always 0) nor the region-to-sequence edge; that is not a corrupt document
but missing ownership information. The fallback is **sequential ownership**: split by declared
count and put any surplus regions into the first sequence (index 0, already implemented by the
call site's `unwrap_or(0)`). Better to put clips on the first track than to show nothing; a
missing real layout only logs one rate-limited warning.

## `SkippedRegion`

Why skip instead of fail: a zero-length item, a MIDI item (ARA gives no audio source) and a
region referencing a deleted source are all **local** problems. Any one of them used to make the
whole mapping return `Err`, which set `DocumentSession::ready` to `false` and bricked the
instance permanently. Now each region is isolated: the bad one yields no clip and the rest
proceed as usual.

## `SkipReason`

### `SkipReason::InvalidPlaybackPosition`

Why it is separate from "non-positive duration": the causes differ. A non-positive duration is
the host expressing a zero-length item; a non-finite position means the host geometry is
**broken**. This case had no validation at all in the mapping layer; the bad value was carried
into the min/max guard of `RenderInput::render_with_progress`, where it became a failure of the
**whole** render (`unsupported host position`), and after 8 retries automatic rendering stopped
for good. Skipping per region here lets the remaining clips publish as usual.

### `SkipReason::SourceWindowOutsideSource`

The source window of the region lies completely outside the source; no material is readable.

Why it is separate from "source does not exist": the causes and next steps differ. A missing
source is a host model problem; this one is the host-reported modification duration being
out of range overall (when source and project sample rates differ the host converts the
modification duration at the project rate). Merging them would point the log in the wrong
direction.

It now only appears under the escape hatch: the default behaviour emits one **degenerate row**
(I9: any mapping anomaly may degrade one stretch of audio only and must never make a clip vanish
from the timeline). This reason code remains for the historic behaviour under
`HFS_ARA_DROP_OUT_OF_RANGE=1` and for diagnostics when a row truly cannot be shown.

### `SkipReason::MidiItemWithoutAudio`

The region belongs to a **MIDI item**: it has no audio and the MIDI content is taken over by the
plugin inventory side.

Why a class of its own: a MIDI item has no audio source in ARA. Filing it under `UnknownSource`
would make logs and "waiting_clips" report a **normal** MIDI item as a corrupt host model, and
the user would try to fix a problem that does not exist. This skip is information, not a fault.

## `MappingOutcome::clip_regions`

Aligned **one to one** with `timeline.clips`: which index of `doc.playback_regions` each clip
came from.

Why the alignment must be returned: the caller (`ModelHandle::remap_and_log`) hangs clip identity
back onto the region key. It used to align by zipping "document order" with surviving regions;
once any region is skipped, that zip shifts everything and attaches identities to the wrong
clips. Returning the alignment cannot go wrong.

## `MappingRows`

The **assembly input** for an ARA document: one track table plus one region table.

Why it is not a timeline: the assembler (`hifishifter_kernel::editor::assembly`) is the only place
that decides "which clips exist". This structure only carries ARA readings: one region per row,
**not one clip**. So "a loop-extended item gives several regions per loop cycle" no longer turns
into several clips: they hang on the same item and produce **one** clip.

## `MappingIdentities`

**Stable identities** supplied by the caller, aligned by index into `doc.playback_regions`.

Why it is needed: position-derived identities (`ara-clip-{index+1}` / `ara-track-{N}`) **all shift
forward** after the host deletes, moves or reorders a region / track, while the parameter tables
(`params_by_root_track`, parameter atlas, `track_bindings`) are all indexed by identity. One
deletion would then attach the edits of the remaining clips to the wrong clips, or make the
identity unfindable. `region_key` is a token ARA guarantees stable within one document, and
deriving identities from it removes that whole class of misalignment.

Why a region has no persistentID: `ARAPlaybackRegionProperties` has only `transformationFlags`,
four time spans, `regionSequenceRef`, `name` and `color` (`ARAInterface.h:1012-1073`), **no**
persistentID. So the in-session identity can only come from the region key (model-ref key).
Cross-session identity is the (modification, sequence) signature of `TrackBindings`.

### `MappingIdentities::sequence_ids`

The host **model-ref key** of each region sequence (empty string = unknown, fall back to
positional identity).

Why not persistentID: `ARARegionSequenceProperties` has no such field (see `AraRegionSequence`);
the only stable token the host gives is the model-ref key.

Why the **full length** (including destroyed slots): it shares one flat index with
`AraDocument::sequence_refs` and `region_sequence_index`. Filtering out destroyed slots would shift
all later identities forward by one: a new sequence would receive someone else's id and a real new
track would fall back to positional identity, which is exactly the shape of "an extra track appears
after a split". Destroyed slots hold an empty string here and `Self::live_sequences` separately
says "this track must not appear".

### `MappingIdentities::live_sequences`

Liveness flag aligned with `sequence_ids` (`false` = the host destroyed that sequence).

Why it must be separate from `sequence_ids`: an empty string can mean "destroyed" or "a live
sequence for which the host gave no key". The former must not appear on the timeline; the latter
must be kept with a positional identity.

## `ara_document_to_timeline_reporting`

Mapping convention: see the module docs. Stretch lands in the take's `playback_rate` through
`durationInModificationTime / durationInPlaybackTime` and not through the `isTimestretchEnabled`
flag.

Only document-level structural inconsistency fails the whole document: `Json` (unparsable) stays a
fatal error, because with no readable shape there is nothing to map. A problem in one region is
always degraded to a skip, and missing region-to-sequence ownership falls back to sequential
ownership (see `region_sequence_of`), no longer failing the whole document.

## `ara_document_to_timeline_reporting_with_identities`

Implementation of `ara_document_to_timeline_reporting`; with `identities == None` it uses
positional identities.

Why it is now only a thin shell: the step that builds clips moved into
`hifishifter_kernel::editor::assembly` (the assembler). The original signature stays so that
callers that look only at the ARA document and not at the host inventory (tests, diagnostics,
ARA-only hosts) still get a timeline, **byte-identical** with the old implementation's output:
that path is equivalent to `assemble(&[], &rows)`.

## `ara_document_to_rows`

ARA document to **assembly input**: one row per playback region, **not one clip**.

Why "building clips" was taken away from here: in the plugin the same Clip used to be produced in
two places, from the region and from the host item, and the criterion associating the two was
"all four geometry values equal". A loop-extended item gives several regions per loop cycle that
never equal the whole item, so they neither got the item identity nor were merged, and the result
was "a loop is extended and N extra clips appear in the UI". The assembler gives a clip a single
source; this function only translates the ARA readings into the table the assembler understands.

The conversion conventions all stay here: project rate / source rate conversion, resolution of the
SECTION and mirror windows, the "outside the source" skip and its rate-limited reading. They are
facts of the **mapping**, unrelated to assembly.

### Domain decided once

Start / end / rate must land in the same domain (I10). The decision is in
`resolve_modification_domain`: two verifiable fingerprints, never the host name.

### Track rows are `Option`

A destroyed sequence slot must **not appear** on the timeline. A host often destroys the old
sequence and creates a new one on split; if the old slot still produced an `ara-track-{position}`
track, the user would see the intermediate "old track empty, new track holds the clips" state.
`None` makes the slot produce no track while keeping the index alignment (ownership still uses the
uncompressed flat slot).

### `regions_per_sequence`

Why this count is needed: this function builds one track row for **every region sequence**, and
the host creates **empty** sequences (no region yet) for the tracks it creates itself. Such a
sequence has no visible content in this instance: drawn, it would be an empty row nobody can
operate. The user report "after importing audio in ARA an extra track appears out of nowhere and
goes away after reload" is exactly this.

Why the criterion does not kill empty tracks the user created in the host: the authority for those
tracks is the **host inventory** (`present_host_inventory` builds a row for every track in
`ui_tracks`, even one without items). The mapping layer only has to guarantee that it does not
invent a track the host never reported.

Why "zero regions" and not "zero clips": a region is a fact of the host document, a clip is an
assembly product. When a region is skipped (source missing, ...) its row should still remain so
the gap is visible.

### Track identity and order

Identity uses the host model-ref key, not persistentID: `ARARegionSequenceProperties` has only
name / orderIndex / musicalContextRef / color (`ARAInterface.h:775-793`), **no** persistentID
(audio source / modification / processing algorithm have one). The stable token available is the
host model-ref key, passed in by `ModelHandle` through `MappingIdentities`; only when it is
unavailable does it fall back to position, which shifts the identities of the other tracks after
the host deletes a sequence.

Why `order` takes the host's `orderIndex` and not the enumeration number: the enumeration number is
"the order the host handed to us", while `orderIndex` is "the track order the host considers". They
differ after a host reorder, and the kernel sorts by `order` (`siblings.sort_by_key` in
`state/model.rs`); using the enumeration number would leave the plugin track order at its
pre-reorder state. Only the **sort value** changes here: `track_ids` stay in flat position order
because `region_sequence_of` returns flat indices, and reordering the array would shift every
region-to-track ownership.

Sequences with zero regions produce no track row (criterion: see `regions_per_sequence`). The slot
stays `None` at its flat index, the existing meaning of "this slot has no track", so that even if
a region points here because of a host index mix-up it falls back to the first live track and not
to a row that does not exist.

### First live track

The first live track is where a region that points at a destroyed sequence lands (one batch of
clips must not vanish because the host rebuilt a sequence).

Out of range and "destroyed slot" are two different things: out of range means the document itself
is inconsistent (the host gave a nonexistent index) and the region is skipped, as before. A
destroyed slot (`Some(None)`) is the normal case when the host rebuilds sequences on split: fall
back to the first live track so the clips do not disappear as a batch.

### Rate and identity of a clip

Rate: the host-declared duration ratio, times the "project rate / source rate" correction. The
correction accounts for the fact that the host converts modification duration at the project rate
(see `region_playback_rate`): a 48 kHz source in a 44.1 kHz project with no host stretch gives
1 x 44100/48000 = 0.91875.

Identity prefers the region key: position-derived ids shift forward after the host deletes an
earlier region, while all parameter tables are indexed by clip id, which is the direct mechanism of
"edits do not update ARA". The key is a token ARA guarantees stable within a document (the host
treats it as an opaque handle), and destroying a region only removes it without reusing a live
key, so it does not reorder on deletion.

### Source window: convert the whole project range together

Start and end must be in the same domain. The host's `startInModificationTime` and
`durationInModificationTime` are in the **project**-rate domain (when source rate != project rate
the host converts modification time at the project rate; see `region_playback_rate`). The source
span the kernel consumes is `durationPlay x playback_rate`, and `playback_rate` **already
contains** the `projectRate / sourceRate` term, so the end was always converted **correctly** while
the start was not. That is the root cause of "the later the split, the likelier a clip is lost":

    overshoot = startMod x (1 - projectRate / sourceRate)

Measured on Cubase 15: a 48 kHz / 1526332 frame source in a 44.1 kHz project, with one region
split successively at 10 / 16 / 20 / 22 / 26 / 28 / 30 s. The overshoot of the consumed source
window in the log was 0.8125 / 1.3000 / 1.6250 / 1.7875 / 2.1125 / 2.2750 / 2.4375 s, matching
the formula above with **zero error on every item** (0.08125 = 1 - 44100/48000). Clips starting at
or after 31.1 s were judged "outside the source" (`SourceWindowOutsideSource`) and skipped, which
the user sees as "a clip vanished after a split"; those not skipped had their content shifted
later and their length shortened.

Why the start uses `projectRate / sourceRate` and not `playback_rate`: `playback_rate` also
contains the host's own stretch ratio (`durMod / durPlay`), which for a really stretched region is
not the rate-correction component. **Position is independent of stretch**, so the start is
multiplied only by the rate-correction component; the end still goes through the span the kernel
really consumes, `durationPlay x playback_rate` (identically `durMod x projectRate/sourceRate`).

Why clamp instead of reporting an error: when no rate is available (the host did not report it)
the whole window is in the project-seconds domain, and clamping is **pitch-preserving**: the source
plays at its own rate and the missing part stays empty (ARA defines "reading past the end of the
source" as silence). This overshoot used to travel on to render validation and be rejected by
`SnapshotError::InvalidGeometry`, which is **fatal**: not a single clip of the whole timeline could
publish. An out-of-range source window must never cost the whole timeline.

Why clamp only when the duration is known: `duration_seconds` is derived from `sampleCount /
sampleRate`; when the host gives no sample count it is 0 ("unknown", not "zero length"). Treating
unknown as zero length would clamp every region to empty and skip them all, which is worse than the
old fatal rejection.

### Start by domain

Source domain => unchanged (the host reports source seconds); project domain / undecidable =>
multiply by `projectRate / sourceRate`. **Only the start needs this layer**: the end goes through
`durationPlay x playback_rate`, and `playback_rate` already contains the same rate-correction
component, which holds in both domains (see `region_playback_rate`). The multiplication used to be
**unconditional**, so every REAPER (source-domain) region start moved later by 8.8% and later
regions went out of range and were dropped; the user saw "later clips vanish, endless waiting for
host audio".

### I9: a whole out-of-range window degrades one stretch of audio and never makes a clip vanish

This branch used to mean "the whole region does not exist": no `RegionRow` was produced, so at
assembly the item could not get a media identity, so the UI showed a placeholder with no waveform,
no original pitch line and "waiting for the host to finish audio allocation" forever, so it never
entered `document.clip_ids`, and the display and analysis projections stayed **permanently
different** (which fuelled self-excited rendering).

Now: one **degenerate row** is produced (empty source window, position clamped into the source);
the clip keeps media identity / name / geometry and the render side outputs silence for an empty
window. The user sees "a named, silent clip" and not "the clip is gone".

Why the field numbers are logged: only `index:reason` used to be logged and the next forensics round
had to infer from the log which window went out of range (this round's root cause was found that
way). Printing the four quantities directly avoids inferring it again.

### Tolerance for the end check

The end is computed as `raw_start + durPlay x playback_rate`, so it necessarily differs by a
**floating-point tail** from `duration = sampleCount / sampleRate` (measured on Cubase: a region
covering the whole source printed `[0.000000, 31.798583] exceeds (31.798583s)`, differing only in
the last ulp). The earlier strict `<` was hit by **every region reaching the source end**, 187 times
in a real log, drowning the out-of-range reports that matter. The tolerance is one source sample
period: a sub-sample overshoot is by ARA definition "read as silence" and not a fact worth a log
trace.

After the start conversion is fixed this should **no longer appear** (the converted window falls
exactly inside the source). It stays as a regression sentinel: if the host changes its conversion
convention this is the first place to alarm. It is rate-limited so that it does not print for every
region on every recomputation.

### Why the length is not clamped to the renderable source span

The project length is a **host** fact: a plugin clip must be as long as the item in the host, or the
UI would show a clip shorter than the host's. The sample gap caused by "the source window was
clamped short" is zero-filled by the render layer (see `render/input.rs`): ARA defines "reading
past the end of the source" as silence, so the missing part is not an error.

### Index stability

The index is the **original document index** (`ara-clip-{index+1}` matches it), so the identity
stays stable when a region in the middle is skipped and never shifts forward because of skipping.

## `summary_line`

One verifiable summary line.

Why the format is pinned: capture logs must be diffable; criterion A1 ("the number the plugin sees
equals the actual project") is decided by comparing this line. If the field order or spelling
changes, historic logs are no longer comparable.

## `clip_starts_line`

Records the playback start of each clip so that ARA updates can be checked after the host moves an
item.

Why only the first 8 entries: this line used to be the **full array**: 104 clips are about 1.5 KB,
and it is printed on every settle (every edit the host makes); in the 3-hour field log it was pure
volume. It only has to answer two questions: "which clips are in this round" and "are the starts of
the first few right", and the first 8 suffice for the latter. The total stays in the line, so "how
many are missing" can still be read.
