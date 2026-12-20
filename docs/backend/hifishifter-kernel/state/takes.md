# takes.rs

Source: `backend/hifishifter-kernel/src/state/takes.rs`

The `TimelineState` take command layer: take / flat-projection sync, reversal, channel mode,
pack and explode. A take is the "one clip holds several versions" domain logic, whose concerns
differ from the geometric clip commands in `super::clips`. The methods were moved mechanically
out of the giant `impl` block in `model.rs` with zero behavior change; types live in
`super::model`.

## `TimelineState::attach_midi_pitch_source`

Why preview is turned off: a reference is not for listening. The user wants the vocal to
follow the pitch line of this MIDI, not to hear the MIDI again. With preview on, the vocal and
the reference would sound together and the user would take it for a double-playback bug.

Why the name becomes "Reference · X" (the literal is Chinese in code): from now on the take's content is not the
clip's own. When the MIDI editor opens, the user must see at a glance where it came from,
otherwise "when did I draw these notes for the vocal?" is the inevitable next question.

Why the source window is not overwritten: the target clip usually has audio (`source_path` is
non-empty), and `set_midi_take` only fills `source_end_sec` on pure MIDI takes. The vocal's trim
window is its own decision; attaching a reference must not make it jump back to the content
length.

## `TimelineState::project_pitch_references`

Why it exists: the provenance is just an id. After the source clip or the source take is
deleted, or the source take stops being MIDI content, the id dangles: the banner would still
read "taken from 'Bass'" although the notes have long been the take's own.

Why only the provenance changes and the notes stay: notes are visible, undoable user content.
Deleting one source clip must not delete content of another clip. After the fallback the vocal
keeps following the notes that were already written into it.

## `TimelineState::set_midi_pitch_source`

Why preview is not changed at the same time: pitch source and preview are two orthogonal axes.
A take can be both a source and previewed, or neither. A switch changes only its own switch.

Why `keep_indices` is expressed as muting: muting is an existing, visible, undoable, editable
note property, and flatten already skips muted notes. A new "participates in derivation" flag
would create a second "is this note effective" concept whose difference from muting users could
never explain.

Disabling a source keeps its rules unchanged (re-enabling needs no re-selection) and touches no
note: derivation is a function of content, so cancelling it must not rewrite content (the old
expectation "notes are still there when switching back to MIDI take" must keep holding). The
patch semantics are exactly the fix for "turning it off and on loses the selected notes": the
switch is not the rules.
