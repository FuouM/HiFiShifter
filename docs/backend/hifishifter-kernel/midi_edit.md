# midi_edit.rs

Source: `backend/hifishifter-kernel/src/midi_edit.rs`

Editing primitives of a MIDI Take. This layer holds only pure functions: input a
`MidiTakeData` and a `MidiEditPatch`, output a new `MidiTakeData`. It does not touch the
timeline, the host or the undo stack, so the standalone app and the ARA plugin can share one
set of note-editing semantics (insert / delete / update / replace / quantize / transpose /
legato), while "one gesture = one history entry" is the command layer's job.

## Why a patch rather than writing the whole data back

While the editor is open the host or another window may already have changed this MIDI.
Writing the whole data back would silently overwrite those changes. A patch carries
`expected_hash`, the content hash is checked before applying, and a conflict fails explicitly
(`midi_take_conflict`); the caller refreshes and lets the user redo.

## Index semantics

The indices of `RemoveNotes` / `UpdateNotes` are relative to the sorted snapshot that
`expected_hash` refers to (the order after `MidiTakeData::normalize`). All indices in one patch
are interpreted against the same snapshot and do not shift with a previous operation; this is
the convention least error-prone when the frontend drags several notes.

## `MidiEditStep`

Why the frontend supplies it: "was this step a quantize or a transpose" is known only by the
layer that issued the command. Every op in the patch is `ReplaceNotes`; quantize, transpose,
legato, velocity and expression have exactly the same data shape. The backend cannot infer the
meaning from the ops and should not guess; a wrong guess puts a wrong operation name into the
undo list.

Why `Option`: older frontends (and the kernel's own tests) do not send the field. The default
is unlabelled and the command layer records `EditMidiNotes`, identical to the behavior before
the field was added, so this is a backward-compatible addition that needs no history migration.

## `MidiEditOp`

Field-name contract: variant names are `snake_case` and the field names inside variants are
`camelCase`. The two namespaces are controlled by two different serde attributes: `rename_all`
only applies to variant names, field names need `rename_all_fields`. Without the latter, only
variants with an underscore in a field name (currently `SetLength { length_sec }`) would reject
the frontend's `lengthSec`; the error occurs at deserialization and is wrapped by the command
layer as `invalid_patch`, which looks like "nothing happened". The contract is pinned per
variant by `tests/midi_edit_op_json.rs`, and renaming a field requires changing that test.

## `MidiEditOp::SetLength`

Explicitly sets the take's content length (source-domain seconds). It is the only write entry
of the content length. It writes `MidiTakeData.length_sec`, not `clip.length_sec`: the content
length is a content fact (loop period / total content length), the clip length is a placement
fact (the width of the rectangle on the timeline). Changing the content length does not move
the clip boundary, changing the clip length does not change the content length; the two relate
only inside the Loop playback window through `clip_playback_window_sec`.

Why a value below the content end is raised: `MidiTakeData::normalize` converges the content
length to `max(explicit content length, end of the last note)`. Allowing shorter would create a
take with a 4 s content length yet a 12 s note: the loop period is 4 s, the 12 s note always
falls outside the loop, cannot be heard in preview, while it is plainly on the canvas.

Why both key names are accepted: `rename_all_fields` makes serialization emit only
`lengthSec`; `alias` lets old callers (plugins, scripts, cached patches) keep sending
`length_sec`.
