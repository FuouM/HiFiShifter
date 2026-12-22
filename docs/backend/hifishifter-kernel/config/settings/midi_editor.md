# config/settings/midi_editor.rs

Source: `backend/hifishifter-kernel/src/config/settings/midi_editor.rs`

## `MidiEditorSettings`

The MIDI editor's own grid / snap / default settings slice. The field table is decided by the
frontend `features/midiEditor/settings.ts`, and the two sides are aligned by the gate
`G-SETTINGS-PERSISTED` (same names after camelCase serialization). Same division of labour as
`TimelineSnapSettings`: the backend only stores, and validity is enforced by the frontend's
`normalizeMidiEditorSettings`; a second validation here would write the knowledge "which
grids are supported" twice.

Why `extra` must exist: this layer is **pass-through storage**. When the frontend adds a field
and the backend forgets to, without a fallback the field is silently dropped at the **next
save**; the user sees "the setting is gone after restart" and no log says so (plan section
0.5: 15 of 24 fields were lost this way once).

Why independent fields instead of reusing `snap_enabled` / `grid_size`: timeline snapping
serves clip edges and the cursor, MIDI snapping serves note starts and ends; the usual
divisions differ (timeline 1/4, MIDI 1/16) and so does the object acted on. Sharing one would
make "change the whole project grid to line notes up to 1/16" the only path.

## `MidiEditorSettings::audition_while_editing`

Why one field: drawing and dragging are two granularities of one action, answering the same
question, "do I want to hear the content while I change it". Two fields would give an editor
that is "half audible" with nothing in the UI explaining why (see the frontend
`MidiEditorSettings`).

## `MidiEditorSettings::lanes`

The controller **lane stack**. `None` = the field is not in the config (new install / old
version), so the frontend can use its own factory lane stack; `Some` = the user built one and
it is stored back unchanged. **No default is written** on purpose: the backend does not know
the internal shape of a lane stack and has no standing to decide "which lanes are the
default".

## `MidiEditorSettings::note_labels`

Why a four-valued enum (`none` / `channel` / `length` / `both`) instead of two booleans:
"channel number" and "length" are written at the right end of the same note, and two booleans
make four states, two of which need the user to remember which switch maps to which number.
An enum turns the four states into four **names**.

## `MidiEditorSettings::ruler_unit`

Why MIDI has its own copy: the piano roll grid is **musical** durations (sixteenth notes, bar
lines) while the project's main unit defaults to seconds; "cells are bars, ticks are seconds"
on one ruler is two coordinate systems.

## `MidiEditorSettings::palette_recent`

Why a string array and not an enum: it is read and written across versions. After a command is
removed, that entry in an old config must **quietly disappear** instead of failing the whole
config deserialization. Filtering happens on read (frontend `midiCommandPaletteModel`).

## `MidiEditorSettings::extra`

Fields the frontend added that the backend does not know yet are **kept unchanged**; see the
type notes: this is the only guarantee that the next added field is not lost again.
