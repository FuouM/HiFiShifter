# midi.rs

Source: `backend/src-tauri/src/commands/midi.rs`

MIDI import and take-level editing commands. Parsing, the selection window and curve writing live
in the kernel (`hifishifter_kernel::editor::midi_import`) and the ARA plugin runs the same
implementation. The app side keeps only what is unique to it: local MIDI clips. The plugin's
timeline is a projection of the host manifest (`workspace_timeline_locked` keeps only clips with an
assigned region), so it cannot create local clips.

## `create_midi_clip`

The command is also the entry that **materialises an empty editor**: when the user draws the first
note, the frontend puts that content into `init`, so "create clip" and "write the first content"
are one state change passing through a single `checkpoint_timeline`, and the operation history
contains exactly **one** "new clip" entry.

The frontend then needs three things at once: which take to bind to, what the content is, and how
the timeline changed. `takeId` answers the first (a new clip always has an active take; guessing
null would misalign the binding key and the session cache key), `snapshot` the second (saves a
`get_midi_take` and polling), and the scoped `payload` the third (saves a full `fetchTimeline`).

The payload is **scoped** because creating a clip changes only one clip of the project. A full
payload would serialise the notes of every take (a 50k-note take is 4-6 MB) while the frontend only
needs to merge that one clip by id (see the `scope_clip_ids` branch of `helpersTimeline`).

## `edit_midi_take`

Failure paths return a snapshot too: the frontend decides its next step by whether the reply
contains a snapshot (with a snapshot the content changed elsewhere and the edit can be rebased;
without one it knows nothing). Every failure path used to omit the snapshot, so the frontend's
"no snapshot" branch silently dropped **all** failures: after pressing OK the user saw neither
success nor any message.

The final state of a commit is a read-back: `data` returned by `edit_midi_take` is the normalised
content after writing; the snapshot is read again and `contentHash` and `expressionRoundTrip` are
handed to the frontend together, so "what was written" and "the next CAS base" cannot disagree.

The payload describes only the written clip. The reply used to carry the **full** timeline: a take
with 50k notes serialises to 4-6 MB while the frontend changed only one clip, and the payload is
deserialised on the WebView main thread, so every "edit one note" moved the whole project for a
single drag. The scoped payload (`to_payload_scoped`) exists for exactly this: it carries only the
`clip_id` clip and the frontend merges the rest by id, keeping references.

## `copy_midi_take`

"Export .mid" and "copy to DAW" must produce the same bytes: two SMF encoders would sooner or later
give "the exported file round-trips but the copied one does not". It uses `build_midi_take_bytes`,
byte-identical to `export_midi_take`. The timeline lock is dropped before writing the clipboard:
writing the system clipboard may back off and retry up to about 800 ms when another program holds
it exclusively, and holding the timeline lock meanwhile would stall playback polling and all edits.

## `read_midi_file_notes`

Separate from `paste_midi_notes`: the latter reads the SMF blob on the **system clipboard**, which
requires the user to "copy as MIDI file" elsewhere first, so "merge the second part of this .mid
into the take" had no entry point. Both share the parser `parse_smf_to_take`, so "multi-track merge
/ time zeroing / channel preservation" have a single implementation.

## `read_midi_file_summary`

The drag ghost's width equals the imported clip length, which is the content span (import defaults
to `close_leading_gap = true`). Sending all notes to the frontend for two numbers would mean a few
hundred KB of JSON per drag while the ghost redraws tens of times per second. The core caches by
`(path, mtime, size)` (8 entries), so dozens of queries for one file parse it once.

## `split_midi_clip_tracks`

The file is re-read rather than grouped by notes: after a multi-track merge notes carry no "which
track" marker, and a split must rebuild not just notes but each track's name, tempo/time signature
and role. The take keeps `source_path` (see `MidiTakeData::source_path`) and the **same parser**
re-reads it, giving exactly what importing each track unmerged would have given.

## `history_op_for`

`HistoryOp` is a closed kernel enum (the frontend cannot invent a key and write it into the history
file), so this layer is a controlled mapping; unknown or missing steps fall back to note editing.
Callers without `step` are only old frontends and the kernel's own tests, both editing notes, so
that default is the most accurate one.

## `attach_midi_pitch_source` / `bake_midi_pitch_source`

One command: writing take content, enabling the pitch reference and refreshing the derived mirror
must land in a **single** checkpoint; splitting into several IPC calls would create several undo
steps for one click. The rules are optional because swapping the source must not reset the user's
channel mask and flatten mode to factory defaults ("I just want a different singer", not
"reconfigure the rules").

Baking coexists with "in place as source": in place is the default (one copy of the data), while
baking means "I want a snapshot now, unaffected by later source edits". Both only happen when the
user asks explicitly.
