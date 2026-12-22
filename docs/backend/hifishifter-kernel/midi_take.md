# midi_take.rs

Source: `backend/hifishifter-kernel/src/midi_take.rs`

MIDI Take data model, migration and derivation algorithms.

## Why this layer exists

Historically `ClipTake.midi_note_data` did two jobs: it stored the note content, and it
"overrode this stretch of the original pitch line". The first is content, the second is a
derivation. Mixed into one `Option<Vec<MidiNoteEvent>>`, every consumer that saw non-empty
notes could only guess: is this a MIDI clip or a pitch-reference block?

This module separates them:

- `MidiTakeData` is the authority for take-level MIDI content;
- `MidiTakeData::pitch_source` is the optional derivation rule that makes it a pitch source;
- `ClipTake::midi_note_data` is demoted to a legacy compatibility mirror.

## Why "derivation" and not "role"

A role is an exclusive enum: a take is either note content or a pitch reference. But "this
bass is both the MIDI I am editing and the source of the vocal pitch line" is the most
common need. A derivation is a function of the content, not another form of it, so it can
exist orthogonally to the content, be toggled in place, follow edits live, and never needs
to be saved.

The old implementation expressed "extract some notes as a reference" as "copy out a new
clip", which meant two copies of the data: editing the source notes did not move the
reference line, yet users assumed they were one. In the derivation model "extract" only sets
a field on the take (plus optional muting); there is no second source.

All times remain source-domain seconds, the same ruler as audio Takes, kernel rendering and
the existing `MidiNoteEvent`. A beats clock is deliberately not introduced: after import,
MIDI should keep its absolute time when the project BPM changes, like audio.

## `MIDI_TAKE_MAX_SEC` (24 hours)

The frontend `MIDI_TAKE_LENGTH.max` is the same number. If the two diverged, a range would
be drawable but not storable: anything the user draws after 24 hours would be silently
dropped at the next `normalize`.

## `MidiTakeRole` (legacy role)

It is kept as the deserialization target of `MidiTakeData.role`. Old project files contain
`role: "pitch_reference"`; `MidiTakeData::normalize` folds it into `pitch_source` and clears
it immediately, and it is never saved again (see `skip_serializing`). New code must not read
it; the criterion is `MidiTakeData::has_pitch_source`.

## `MidiFlattenMode`

There is no `Channel(u8)` any more. "Only channel 3" and "channels 1 and 3" are two values of
the same concept, not two modes. Once channel selection moved to
`PitchSourceOptions::channels`, the flatten mode only decides which note wins when several
sound at once; the two are orthogonal.

## `PitchSourceOptions::channels`

A mask rather than `Channel(u8)`. The old `MidiFlattenMode::Channel(u8)` could express only
"one channel", so "extract by channel" had to create one clip per channel.

## `PitchSourceState`

The switch and the rules are two fields, not `Option<PitchSourceOptions>`. "Is it enabled"
and "which rules" are separate questions. With a nullable field, turning the source off
would forget the rules, and on re-enabling the app could only guess again from the current
selection: a user who had picked "channel 3 only, lowest note" would get the whole take
after one off/on cycle.

Now disabling only flips `enabled` and keeps `options`. This is also the precondition for
"turning off the source changes no note": the switch is not content, only a read-only
projection switch of that content.

## `PitchSourceTarget`

It is independent of `PitchSourceState` because that is `Copy` (three scalar rules) while
"which clip" carries an id string. Putting the id into the rules would make them non-`Copy`,
and `Copy` is a precondition for checks such as `options == PitchSourceOptions::default()`
and for the audition hot path.

It records provenance rather than recomputing: `attach_midi_pitch_source` writes the source
notes into the target take itself (I707, isomorphic to ARA: one item's take holds both audio
and MIDI). Flattening therefore has a single path (`MidiTakeData::flatten_with`, I705) and
this field does not take part in it. It answers only two questions: what the "from Bass"
banner shows, and whether the reference still counts once the source clip is deleted.

## `LegacyPitchReferenceOptions`

No custom `Deserialize` is written: hand-writing deserialization for one field would turn
`deny_unknown_fields`, defaults and aliases into manual maintenance. A private
`skip_serializing` field keeps the debt inside `MidiTakeData::normalize`.

## `pitch_order_key`

Derived flattening needs an "active notes sorted by pitch" set, and `f32` has no `Ord`.
Comparing with `total_cmp` one by one cannot reach O(log n) in an ordered container; mapped
to u32, the key order of `BTreeSet<(u32, usize)>` equals `total_cmp` exactly (notes are
clamped to 0..=127 by `normalize`, so no NaN).

## `MidiExpressionKind::Raw`

SysEx / Meta / private state, once translated into semantic events, necessarily lose some
bytes on re-encoding. Raw keeps the full message, so the event list may be read-only but
write-back is byte-lossless.

## `ExpressionRoundTrip`

This is an explicit capability bit rather than "not done yet": plugin write-back goes through
`MIDI_SetAllEvts` (whole-table replacement), and `encode_events` encodes only CC / PB / PC /
channel AT / poly AT, so sys_ex and meta would be silently erased. It is therefore computed
at read time: does this take contain events we cannot write back?

## `MidiPreviewSettings::channels`

The audition channel mask answers "which parts of this MIDI do I want to hear", not "what is
this MIDI". Keeping it here makes switching channels only an audition-setting change: no
notes are touched, `content_hash` is unchanged, and nothing is written back to the host.

## `MidiPreviewPatch`

Audition settings also hold timbre and polyphony. Building a `MidiPreviewSettings::default()`
for every toggle would silently reset the timbre and polyphony the user tuned, so the patch
changes only the given fields.

## `MidiTakeData::pitch_source`

It is excluded from `content_hash`. Changing the source channel or the switch changes no
note, so the undo stack must not record a content change. Derivation rules are orthogonal to
content (see `refresh_hash`).

## `MidiTakeData::source_path`

The path belongs to the content rather than the clip. "Split by track" must re-read the
original file: after a multi-track merge the notes carry no "which track" marker, and the
role / BPM parameters used to rebuild clips also belong to the same content. Storing it on
the Take lets copy and take switching carry the origin along. Clipboard sources have no file
path and keep an empty string (the split entry point does not appear for them).

## `MidiTakeData::has_pitch_source` / `MidiTakeData::pitch_reference`

Only `enabled` is checked: whether rules exist no longer equals "is a source", because rules
are kept after disabling. "Is it a source" and "where do the notes come from" are separate
questions; the plugin only ever has the former (always its own notes), the standalone app
also has the latter.

## `MidiTakeData::effective_length_sec`

The content length describes how long the content is, and the content end is decided by the
last note. If an explicit value smaller than the content end were allowed, a take could have
"content length 4 s but a 12 s note": the Loop period is 4 s, so the 12 s note falls outside
the loop forever and is never heard in audition although it is on the canvas.

So there is one rule: content length = max(explicit content length, last note end, last
controller event, 0). It may be longer than the content (trailing silence / loop padding)
but never shorter.

Controller events count as content too: with a CC drawn at 8 s and a take length of 4 s, the
Loop period is 4 s and that CC never plays although it is on the canvas. The old code looked
only at notes. `normalize` writes the result back into `length_sec`, so the length invariant
has a single write entry. The frontend `resolveTakeLength` in
`features/midiEditor/takeLength.ts` is isomorphic to this function (pinned by the same test
vectors).

## `MidiTakeData::normalize`

Besides normalizing, it performs the one-time migration of old projects: `role` /
`pitch_reference` are folded into `pitch_source` and then cleared. Afterwards the legacy
fields are always `None` and are erased on save by `skip_serializing`, so project files
upgrade one way and never carry old and new fields side by side.

The provenance (`pitch_source_target`) only matters while the source is on: turning the
source off returns to the take's own notes (the reference banner and the clip header badge
disappear with it). A dangling provenance would make the UI show "from X" while the
flattening actually uses the take itself, two contradictory statements.

## `MidiTakeData::flatten_with`

Why a sweep line: the old implementation rescanned all notes for every boundary interval.
With n notes there are about 2n intervals times n comparisons, O(n^2): about 2 million
comparisons for 1000 notes and about 800 million for 20000. This function is called on every
snapshot read, every parameter-block layout key, every analysis cache key and every assembly,
and it is not cached. The sweep line keeps the "currently sounding notes" in an ordered set
keyed by (pitch, index), so each boundary costs only O(log n) insertions and removals.

Why it is equivalent: the boundaries after dedup are b[0] < ... < b[m-1]. In the old
implementation the active set of interval (b[i], b[i+1]) was
`start < b[i+1] - 1e-9 && end > b[i] + 1e-9`. Every start / end is itself a boundary and
adjacent boundaries are more than 1e-9 apart, so these two conditions are equivalent to
`start <= b[i]` and `end >= b[i+1]`. Hence "when passing boundary b[i], first remove the
notes with end == b[i], then add those with start == b[i]" gives exactly that interval's
active set.

Why ties stay as before: `max_by` returns the last element on ties and `min_by` the first
(a std guarantee). The ordered set is keyed by (pitch, source index), so `next_back()` /
`next()` give "the highest pitch with the largest index" and "the lowest pitch with the
smallest index", identical bit for bit to the old implementation.

Boundary dedup must equal `Vec::dedup_by` bit for bit: compare the current element with the
last kept element (not with the previous element), tolerance 1e-9. Writing it as an adjacent
comparison would give different boundary sets on chains such as
1.0 / 1.0+0.6e-9 / 1.0+1.2e-9.

## `parity` test module

The derived row on the display side (`features/midiEditor/pitchRow.ts`) must equal the
audio-side `flatten_with` segment by segment. The fixtures are read by both the TS test
(`pitchRow.parity.test.ts`) and Rust. Putting them on either side would make the other side
reference across repositories; `frontend/tests/fixtures` is used because that directory
already exists and `frontend/` is the vitest working directory, so the TS side reads it more
naturally. The Rust side finds it back through `CARGO_MANIFEST_DIR`; if the path is wrong
the test reports "directory unreadable" instead of silently skipping.
