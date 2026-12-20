# capture_edits.rs

Source: `backend/hifishifter-plugin/src/editor/capture_edits.rs`

User edits of the Capture shape: the payload stored together with the VST3 component state.

## Why a separate payload

The edit authority of the ARA shape is `DocumentSession::edits` (one `EditState`), while Capture has no
document: the user's curves live directly on the session's `TimelineState` (see the notes of
`SessionBacking::Capture`). The fields of `EditState` (`atlas` / `authorities` / `copy_seeds` / `fades`)
are all indexed by ARA identity (region key, persistentID), which does not exist in Capture; forcing it on
would send restore through a whole "silently lost when nothing matches" path.

So this payload carries only the part of the timeline the user really owns: curves, scale, Tempo Map,
private group switches and track-level editable settings. It carries no geometry (`clips` / track set):
geometry is re-projected from the capture store. If the material changed the geometry must follow;
restoring old geometry would make clips point at audio that does not exist.

## Why JSON

The same convention as the Capture manifest: it is tens of KB of metadata that diagnostic tools need to be
able to read. A binary format would only buy "one more parser to write".

## `CaptureTrackSettings`

Why only these fields: the others (`id` / `order` / `parent_id`) are geometry produced by the projection,
and restoring them would make the projection fight the archive. `compose_enabled` and
`pitch_analysis_algo` change the render result, and `muted` / `solo` / `volume` / `name` / `color` are
presentation and mix state the user edits directly; both kinds must travel with the project.

## `CaptureEdits::decode` / `stabilize`

Why normalize at decode: old versions wrote the session namespace into keys. Decoding is the only place
that covers both "a new session reading an old payload" and "an old session reading an old payload".

## `CaptureEdits::bind_to_namespace`

`load_capture_timeline` rewrites the ids of the projected timeline into the current namespace; keys in the
payload that do not follow would make `kept.get(root)` always miss and curves would be dropped silently.

## `compact_params` (user data only)

Analysis products (`pitch_orig` / `tension_orig` / `dyn_orig`) are dropped, and so are unedited default
curves. Why derived arrays cannot be stored: they are re-analysed from the source PCM and in a long project
are an order of magnitude bigger than the user's curves; the component state has a hard cap of 64 MiB, and
stuffing them in would make saving fail outright. Only analysis-derived arrays are stripped; every
user-editable curve is kept (including "old payloads missing the marker").

Why separate from `compact_params`: it drops an unedited `pitch_edit` by `pitch_edit_user_modified`, and
that marker does not exist in payloads before generation 9, so using it to decide "is this curve user data"
would delete the hand-drawn pitch of old projects whole. Archive writing and old payload migration must go
through this one.

## The parameter table in the archive

Only user settings are kept; no curves are written, not even the user's. The single authority of user
curves is `target.authority` (sparse runs in project time). The display arrays are its view cache: if they
were written to the archive they would be read back as "user edits", which was the source of "the parameter
line rolls back once per archive". With two copies in the archive, which one wins depends on read order and
not on the user. The analysis baseline (`pitch_orig` / `dyn_orig` / `tension_orig`) is the same: it is
re-analysed from the source PCM and an order of magnitude bigger than the user's curves.

Why they must be cleared explicitly and not "left empty": in old payloads these two arrays could hold
19,300 default values (96.5 s / 5 ms). "Never edited" is represented in the archive as no runs, not as
"nineteen thousand `-1.0`".

Why the analysis baseline is kept when there are edits: `pitch_orig` / `dyn_orig` are the reference for the
rendered "original values"; on a cold restore the render layer folds `pitch_edit` (absolute pitch) into an
"offset from the original pitch". Without them the restored curve has no frame of reference and rendering
falls back to the original pitch of the source PCM; on real machines this showed up as "after reopening the
project the whole drawn pitch line has no effect". They are written for one track only and only when there
are edits, costing a few KB per project instead of "writing 251 KB although nothing was edited".

## Path helpers

`hfs-ui-{pid}-{n}-{rest}` to `{rest}`: `split('-')` is not used because track ids may themselves contain
`-`; `splitn(3)` eats only the two numeric segments and keeps the rest, hyphens included.

## `apply` (overlay)

Why an overlay and not a replace: there are two call sites, restore (the archive's values override the
projection's defaults) and reload (keeping the user's current edits). Both require that what the payload
does not carry stays as it was; replacing would let one restore empty the track set the projection just
built.

Why only tests use it: the production path must send curves through the normalization of
`ensure_params_for_root`, so it calls `apply_project_state` and merges curves into `kept` (see
`EditorSession::load_capture_timeline`). The full version stays for round-trip tests asserting "the two
parts together are all of the user content".

## `apply_project_state`

Why separate from curves: `load_capture_timeline` must send curves through the normalization of
`ensure_params_for_root` (target frame count from the project length, clearing original-line caches that
do not match). Inserting restored curves directly there would bypass it, and when the length does not match
the UI would draw a curve extending past the project end. So that path merges curves into `kept` and uses
this function only for the remaining fields.
