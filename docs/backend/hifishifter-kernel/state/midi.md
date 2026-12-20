# midi.rs

Source: `backend/hifishifter-kernel/src/state/midi.rs`

The `TimelineState` MIDI edit command layer. Pure edit primitives live in `crate::midi_edit`;
this layer finds the take, applies the patch, writes back the active projection and the legacy
mirror, and returns the new snapshot. The standalone app and the plugin command layer both call
it, so "editing MIDI" is one data path in both forms.

## `PitchSourceUpdate`

Why the source switch and "only these notes take part" live in one command: the user presses
one menu item, so undo should be one step. Two IPC calls would give two undo steps with an
intermediate state where the source is on but the other notes are not yet muted; at that moment
the derived line covers the whole take, not the notes the user picked.

Why `enabled` and `options` are passed separately: turning the source off must flip only that
bit and leave the rules untouched. With a single nullable field, "turn off" and "forget the
rules" would be the same write, and re-enabling would have to guess again.

## `MidiTakeInit`

Why it is not "create the clip first, then write the content": that splits **one** user action
into two commands, and the operation log would show "create clip" plus "edit MIDI data" while the
user only drew the first note. Materialization is an implementation detail and must not appear on
the undo stack. With the content inside the create command, creating the clip and writing the first
note are one state change through a single `checkpoint_timeline`, hence one undo record.

## `BakePitchSourceRequest`

A derived line is a function of content: edit the source notes and it changes. To freeze it (for
example as a static reference on another track) a copy must be materialized. It is not the default
path; the default is "act as a source in place", because that keeps one copy of the data.

## `AttachPitchSourceOutcome`

The result of this action lies outside the canvas (another clip's sound changes), and the banner
only says who it is taken from now. The read-out bubble says "set as pitch reference · 12 notes";
that 12 must be the number actually written by this action, so the frontend must not recount.

## `MidiTakeSnapshot::pitch_source_notes`

The roll draws the derived line, the settings dialog previews it and the timeline draws a curve;
all three need the same result. The kernel computes it once (`MidiTakeData::flatten_with` is the
only implementation) and the frontend takes it ready-made. Anything else would be a second flatten
algorithm (I20).

## `TimelineState::validate_midi_pitch_source`

The command layer must know before `checkpoint_timeline` whether the write will fail; otherwise a
CAS conflict also leaves an undo step in which "nothing happened" (Ctrl+Z would first undo thin
air). The criteria must match `set_midi_pitch_source` exactly, or you get either "validation
passed, write failed" empty steps or "validation failed, but it could have been written" dead ends.

## `TimelineState::validate_attach_midi_pitch_source`

Three preconditions, all evaluated before `checkpoint_timeline`: target clip exists, source clip
exists, source take really is MIDI content. They must match `attach_midi_pitch_source` one for one,
otherwise empty undo steps ("validation passed, write failed") appear.

Why the target does not need a MIDI take yet: that is exactly what the entry is for. An audio-only
vocal clip has no MIDI take, and attaching the reference gives it content for the first time.
Requiring content first would force the user to do by hand what they want to do here.

## `TimelineState::create_midi_clip`

`new_midi_take` only tidied the notes. The expression events are filled in afterwards and need the
same filtering of invalid values and time sorting, so `normalize()` runs again. It also recomputes
`length_sec` as `max(explicit length, end of last note)`, which is "the content length is a result,
not a wall": a first note drawn past the draft length makes the clip grow instead of cutting the
note.

## `TimelineState::bake_midi_pitch_source`

The new clip's content is the current derived line, and the new clip is itself a source with the
same rules, so the baked reference line and the source take's reference line coincide on the
timeline and the user never sees two curves at different heights. The window fields are copied
verbatim: any conversion that re-lays the notes in the project domain would drift on clips with
rate != 1 or reversed ones.

Ordering is load-bearing: `set_midi_take` runs `take.apply_to_clip`, which writes the take's own
window fields back to the clip, so a window written before `set_midi_take` would be overwritten
with 0. Install the content first, then overwrite the window fields one by one.
