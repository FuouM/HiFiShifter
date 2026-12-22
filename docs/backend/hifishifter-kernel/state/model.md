# model.rs

Source: `backend/hifishifter-kernel/src/state/model.rs`

The timeline **data model**: tracks, clips, takes, parameter curves, tempo map and undo history.
It holds pure data and its algorithms: no Tauri handles, no audio-device handles, no host state
outside the file system. The runtime container `AppState` lives in `app.rs`.

## Why the model was split from the container

Measured: the dependency closure starting at `mixdown` pulled in `project`, `notebook_assets`,
`hfspeaks_v2`, `temp_manager`, `media` and `recording` (43 modules, 2.57 MB) because the old
`state.rs` mixed the model with the container. After the container was cut out, the kernel closure
became testable for the first time and this layer could move wholesale into `hifishifter-kernel`.

## File layout

`model.rs` only declares the submodules under `model/` and re-exports them (`pub use`), so
`state::model::X` and `state::X` paths are unchanged. The submodules hold the type definitions
(structs, enums, free functions, serde conventions) by topic: `clip.rs` (`Track`, `Clip`),
`take.rs` (`ClipTake`), `timeline.rs` (`TimelineState`, `ProjectState`), `history.rs` (undo
history), `fingerprint.rs`, `track_params.rs`, `clip_geometry.rs` (`clip_*_sec` and loop
placement), `scale.rs`, `kinds.rs`, `payloads.rs`, `serde_maps.rs` and `defaults.rs` (serde
default helpers), `clip_projection.rs` (accessors for the active-take projection fields). The
`impl TimelineState` methods live by domain in sibling files (Rust allows one type to be
implemented across files; see `mod.rs`): `clips.rs` (clip commands), `takes.rs` (take commands),
`params.rs` (parameter curves), `tracks.rs` (track commands), `tempo.rs` (tempo / project
timeline), `payload.rs` (serialization), `source_files.rs` (source-file integrity). Behavior tests
sit in the sibling `*_tests.rs` files.

## `clip_loop_period_sec`

REAPER's loop source wraps the take's **playable range**: the section length when there is a
SOURCE SECTION, otherwise the whole media. The kernel used to wrap by media duration only, so a
"looping take with a SECTION" had a period that was too long and the phase drifted a little every
cycle (audible, invisible in the waveform). The assembler writes the section length into
`loop_period_sec`; audio (`clip_loop_wrap_total_sec`) and the pitch curve
(`clip_loop_cycle_span_sec`) both take the period from this one entry, so "audio and curve each
compute their own and drift cycle by cycle" cannot happen again.

`clip_loop_wrap_total_sec` was introduced because the stretch-cache **producer**
(`schedule_stretch_jobs` `StretchJob`) and **consumer** (`build_snapshot` swap-in lookup) had
different fallback chains (`duration_sec.unwrap_or(max(end,start))` without filtering non-finite
values versus `clip_source_media_duration_sec(...).unwrap_or(source_end)`); with missing or odd
metadata they produced mismatched cache keys and the stretch result never hit.

## `LoopNotePlacement::write_ranges`

The criterion is "a note sounds while the source position lies inside the note", the same ruler as
preview (`midi_preview::note_age`, age in `[0, length)`). So when `first + len` crosses a period,
the **previous** cycle's occurrence still has a tail after the clip start and must be written.

The symptom of missing it is very specific: trimming the clip's left edge a little to the right,
so it lands inside a segment that was just crossed, makes the notes of that segment **vanish
entirely from preview / render / export** while auditioning still sounds. Adding only `k = -1`
is enough, since earlier cycles end before it.

Why an iterator: four call sites (pitch fallback curve, realtime engine, MIDI export, analysis
scheduling) all tile and take a per-frame maximum, and each had its own tiling loop, so the
criterion had to change in four places and one miss produced a surface that disagreed with the
sound. Now "how to tile" has one implementation.

## `place_note_occurrence_frames`: degenerate period

A period shorter than one frame returns `None` instead of `max(1)`. `max(1)` would make it a
1-frame period that looks completely legal, and the downstream `while cycle_offset < total_frames`
would spin `total_frames` times per note (a 115 s clip is 23,042 frames, times the note count)
with no log entry. `None` takes the non-loop path: drawing fewer notes is a visible, explainable
degradation, a 23-second hang is not.

## `plugin_musical_projection`

The plugin's `TimelineState` is rebuilt wholesale on every ARA re-claim
(`ara::mapping::ara_document_to_timeline` carries only tracks / clips / bpm / project_sec), so
`project_scale_notes` and `tempo_map` fall back to defaults. The plugin's own scale must be
**re-seeded** after every rebuild; this pure function is the seeding in functional form, kept in
the kernel so it can be unit tested without an ARA document. `tempo_map` is only returned when
scale change points exist: without them there is no "scale that changes over time", and `None`
keeps the timeline without a tempo map as before. Point `bpm` / time signature come from the
**host readings** (the plugin has a single scalar, filled in as the same values), scales from the
plugin's own change points; host-authoritative fields come from nowhere but the caller.

Ids are deterministic because the projection is recomputed repeatedly and enters the
`workspace_projection` hash; `new_id` (random UUID) would give two projections of unchanged content
different hashes, the `ensure_loaded` early exit would never hold, and every round would reload and
re-render everything. Deterministic ids make "same content => same hash" true and remain unique,
stable keys for the frontend.

## `PitchAnalysisAlgo::effective`

`Unknown` is only "a string this build does not recognize". Treating it as WORLD would silently
change a project's voice, while the frontend dropdown falls back to nsf-hifigan by the same rule
(`resolveEffectivePitchAlgo` in `pitchAlgoOptions.ts`): the UI says nsf-hifigan and the engine runs
WORLD. `SynthPipelineKind::from_track_algo` lists every variant instead of `_ => WorldVocoder`: the
old wildcard silently mapped `Unknown` to WORLD and a new variant never raised a compile error;
that is how "unknown algorithm renders as WORLD" leaked out.

## `serialize_sorted_map`

The **encoded bytes** of `TrackParamsState` are first-class: the plugin uses `restore_digest` (the
hash of `EditState::encode`) to answer "is this payload equal to the online state", and that
decides whether a host undo replay overwrites the online authority. `HashMap` iteration order
comes from a per-instance random seed, so equal content can encode to two different byte strings;
then "the same payload" is sometimes equal and sometimes not, and a **rollback** could be taken for
a **step forward**. After sorting, equal content always gives equal bytes.

Why not `BTreeMap`: these tables have only a few keys (static vocoder params / automation curves)
and the type appears in many `&HashMap` signatures along the render chain; changing the type only
widens the blast radius, while "deterministic written bytes" needs a change in the encoding alone.

## `OriginalPitchState`

The three states are **derived**, not stored (see `crate::editor::pitch_ledger`): the state is a
function of four inputs (curve, content key, layout key, current layout). It used to be a field
(`TrackParamsState` had one), but no producer maintained it: display composition reset it to
`Absent` every round, so the frontend could not draw a single dashed line. Only `Absent` may make
the render gate wait; `Stale` must be drawn and rendered as usual (with a degraded marker), and
the next assembly merely replaces it.

## `TrackParamsState::pitch_projection_fingerprint`

"The key computed by the document differs from the key computed by this projection" has two causes
with opposite handling:

- **Projection fork** (the two timelines hold different clip sets, for example a region that
  temporarily cannot attach to an item): the keys are not comparable. Dropping the key would record
  "not aligned yet" as "needs reassembly", and reassembly waits for inputs that never come, so the
  UI draws the original line as the translucent "not assembled" state.
- **Real geometry change** (the user moved a clip): the key must change and dropping it is right.

The fingerprint is the only reading that separates them: same set => same fingerprint.

## `TrackParamsState::pitch_orig_pending_since_ms`

Once `pitch_orig_key` is dropped, the UI draws the original line as the translucent "not assembled"
state. That is right provided the wait ends. What it waits for is "one assembly round finishing";
if assembly stops converging for another reason (a region that cannot attach to an item, an
incomplete manifest), the wait becomes permanent: the user sees "after moving a clip the original
line never updates", and the log has only one rate-limited `key-mismatch`. With a bound, the side
that exceeds the budget chooses to **show an old original line** (keeping the old key), because
"the line is old" is much closer to the user's reality than "the whole line turned grey".

## `TrackParamsState::dyn_orig*`

`dyn_orig_key` is the **cache-validity** marker: it is written only on a full hit, and when unset
the next call reassembles (see `assemble_and_store`). It therefore cannot answer "which geometry
was this baseline computed from": on a partial hit it is empty although baseline data exists.
`dyn_orig_source_key` is written on every assembly. The parameter editor moves the baseline locally
to the new position during a drag and needs to know when to stop: the criterion is "the geometry
behind the baseline the backend returned changed" (key changed <=> geometry changed). Guessing from
fetch sequence numbers would mis-time: a commit first runs `checkpointHistory`, which increments
`paramsEpoch` (before the backend writes), while the fetch sequence advances when the request is
**sent**, so the watermark is bound to be misaligned with "which geometry the data reflects".

The baseline must stay **absolute** (no normalization): dividing by "the loudest passage of the
group" would make the multiplier lose its absolute meaning and disagree with DAW level meters (see
the header of `pitch_analysis/dyn_analysis.rs`).

`pitch_assembly_partial` is kept apart from "content not analysed": both look like "this line is not
ready" in the UI but need different handling. After a partial hit only a cache landing is missing,
and keeping the previous curve is **correct**; with content not analysed there is nothing to draw.
One boolean would flicker the curve to 0 on partial hits.

## `TrackParamsState::extra_params`

These are **track settings**, not "curve views": they do not take part in the frame grid, do not
change with clip geometry, and are of the same kind as `compose_enabled` / `pitch_analysis_algo`.
Display composition (`RootBaseline`) must carry them over **verbatim**, otherwise every
composition erases them; that was the root cause of "breath / tension / growl have no effect at
all" (`gate_hifigan_effect_curves` could not read `breath_enabled` and stripped all three curves).

`extra_params_removed`: the commit-side merge semantics are "supplied keys override, unmentioned
keys stay", which prevents committing only some roots / keys from wiping other settings, at the
price that "delete a key" has no way to be expressed. This field supplies that third state; it is
non-empty only when deleting, so a normal commit spends no byte on it.

`param_block_edits`: absolute frames would pin a block to its old position because Slip / move /
stretch / reverse / loop all change the source-to-project mapping. Only source-domain anchors and
user intent are stored; the display range is derived by `param_blocks::compose`.

## `ClipContentIdentity`

Cache keys used to be assembled in three places, each reading `source_path` / `content_id` /
`source_file_fingerprint` live from a `Clip`. Those three fields are **view dependent**: the same
material is rewritten differently on two paths:

- editor / analysis view: `source_path` is the materialized analysis copy
  (`.../sources/source-{blake3}.wav`) and `source_file_fingerprint` is the content generation;
- render view: `source_path` is the **ARA source persistentID** (not a file path) and the
  fingerprint is `None`.

So the same content produced two cache keys while the cache has only one slot: analysis writes
under key A and render reads under key B, **write succeeds, read misses**. In the field every clip
logged `no usable source F0 (f0=0)` each round, and the user heard "the parameter line is drawn but
the sound did not change".

The fix is not to align the three fields but to make the key computable **from one identity only**:
this type is constructed only where content is published (ARA assembly, Capture publish, file
import) and then flows with the `Clip` through clones. Any view can read it and no view can change
it; a second key is structurally impossible.

`ClipTake::content_id` and `Clip::content_id`: the analysis cache key used to hash `source_path` and
file metadata, while Capture material is a **session-private temporary file** with a path like
`<localdata>/pcm/hfs-ui-{pid}-{N}-/sources/source-{blake3}.wav`; `N` is a per-`EditorSession`
counter and the whole directory is deleted when the session drops. So **the same audio gets a new
key in every session**, every cache lookup misses and the whole audio is reanalysed: "every playback
reanalyses pitch and the param line flashes". The identity token is stable across sessions.
`content_identity` is the structured superset of `content_id` (token + generation); both are
written by the same publish points and `content_id` is just the string form of the token. Both
**must serialize** on `Clip`: the session-side timeline is rebuilt through JSON (GUI namespace and
material path rewriting happen on that road); a `skip_serializing` field would be dropped by the
rebuild and the key would fall back to private paths.

## `Clip::resolved_content_identity` and `synthesize_content_identity`

"No identity" now means "no analysis and no pitch rendering"; letting an old project or an
externally dragged clip lose its param line forever for lacking one field is worse than a fallback.
The fallback is also a **reading**: if it is ever used, a publish point missed one (see the
rate-limited DEBUG). It is allowed, yet reading live inside the key is forbidden: the fallback runs
once at the load boundary (`normalize_takes`) and writes the result into the clip, so every view
afterwards reads one value. "Read live in the key" means each view reads **its own** copy of the
fields (the render view's `source_path` is the ARA persistentID, the editor view's is the
materialized analysis copy), which is exactly the source of "two keys for one content".

## `clip_projection.rs`: active-take projection fields

The `Clip` fields that mirror the active take (`source_path`, `source_start_sec`,
`source_end_sec`, `gain`, `playback_rate`, `reversed`, `channel_mode`, `loop_enabled`,
`content_id`, `midi_take`, `waveform_preview`, and the rest of the flat
projection) are `pub(crate)`. Other crates read them through getters (`Copy` fields by value,
the rest as `&Option<_>`) and write them through `set_<field>` setters. A setter writes only the
flat projection, exactly like the old field assignment: the take stays the authority, so a
writer that does not call `sync_take_from_flat()` loses the value on the next
`normalize_takes()` (pinned by `clip_projection/tests.rs`). `set_content_identity` and
`set_midi_take` remain the writers that update both copies. `Clip::default()` uses the serde
defaults, so code outside the kernel builds a clip as `Clip::default()` plus setters.

## `Clip::set_content_identity`

Identity is the "one fact, one copy" kind: writing only the flat projection gets covered by the
take's empty value on the next `sync_take_from_flat()`, writing only the take leaves consumers of
the flat projection (content key, render key, digest) with the old value. Both paths must go
through this writer.

## `Clip::clip_gain`

REAPER's item gain and take gain are two independent quantities and the user turns the **item**
gain on the timeline knob. The model once had only the take layer, so the value turned here was
written into `TAKEVOLPAN` on export and the item knob in REAPER still showed 0 dB: the two layers
were multiplied into one number on import and export had to guess a layer. Merging them again
returns to the same problem: item and take are **two** knobs, and after merging them into one
number any export layer disagrees with the user's other layer.

## `Clip::audible_gain`

If the product of the two layers is scattered over render, mix, export and waveform, a missed
factor shows as "some stage is half as loud / twice as loud", a deviation that is almost invisible
in unit tests. Everything goes through here.

## `ClipTake::set_midi_take`

`source_end_sec` has two identities: a **derived projection** (equal to the old take content length;
written by this function on creation / import / content-length change) and an **explicit window**
(after Slip / reverse / loop wrote an anchor it no longer equals the content length). Only the first
should follow a content-length change. The criterion is "does the old source_end equal the old
content length": paths that write an explicit window always make it deviate, so equality means it is
only a projection of the content length.

If this is not done: the user changes the content length from 4 s to 8 s while `source_end_sec`
stays at 4 s, the Loop's `clip_playback_window_sec` / `resolveMidiClipWindow` keep reading the old
window, and "the content length shows 8 s but it still loops inside 4 s": the notes on the canvas
and the sound are misaligned.

For a pure MIDI take the default source-domain end is the content length (a stale 0 or old item
length would fold the phase of a reversed loop anchor), but only fill it when the window is
**empty**: Slip / reverse / loop anchors are written explicitly by edit commands, and overwriting
unconditionally flattens them. The symptom only appears when "editing one note after sliding": the
window jumps back to the content length although the user thinks they only changed a pitch. The
same discipline "the source window has exactly one writer" is in `slipWindow.derivesSourceEnd`.

`Clip::set_midi_take` / `ClipTake::set_midi_take` (D-15): the two same-named functions once evolved
separately: the window discipline was added only to the take version, so content written through
the clip entry flattened the anchors written by Slip. The division of labor is written in the
source because functions with **the same name but different semantics** cannot be told apart in
review; only a comment can.

## `Clip::normalize_source_window`

Why only collapse is repaired and not rewritten by the derived formula: a non-loop forward clip's
`source_end_sec` does equal `source_start + length * rate`, but for **loop and reversed clips
`source_end_sec` is an independent anchor**: its difference from the derived value is legal and
necessary (a "looping take with a SECTION" and "reversed leading silence" are both expressed by that
difference). Unconditional rewriting would erase the anchor semantics entirely, the very pitfall
`set_midi_take` stepped into in the previous round.

A collapsed window is a state with **no legal interpretation**: the span is the period source of all
loop / wrap / tiling math, and after it goes to zero a 115-second clip is amplified 23,042 times.

`LOOP_PERIOD_MIN_SEC`: a period three orders of magnitude below one frame (5 ms) has no displayable
meaning. It must be cleared rather than kept, because `loop_period_sec` is the period source of all
wrap / tiling math and the consumers expand `ceil(span / period)` blocks per source clip. A 1e-7 s
period on a 257 s clip is 2.5e6 blocks per note; measured in the frontend
(`paramBlockComposition.degenerateLoop.test.ts`), 200 notes blow the JS heap up to 4 GB and OOM, and
the user sees "hold Alt and drag a MIDI take and the whole window dies". Clearing to `None` lets the
derivation chain fall back to content duration / window span, both always more than one frame.

Inversion: a loop window with `end < start`. The loop's `[start, end)` is the stored wrap window
itself, and when it is reversed the span is negative and the wrap math runs backwards. The field
logs really contain such a clip (`window=[-54.855,-170.066) span=-115.211 loop=true`); the old guard
looked only at `|end - start|`, an inverted window has a positive absolute value and was taken as
healthy. Reversed playback is not in this list: its `source_start = source_end - span` always
satisfies `start < end`.

## `Clip::migrate_legacy_gain_split`

Before the item / take split a project had a single gain, stored on the **take**. The knob now
edits the item layer; without promotion, opening an old project would show the knob at 0 dB while
the old -6 dB is still audible. Promotion happens only when the item layer is still 1.0 and all take
gains are equal: moving G to the item and setting each take to 1 leaves `clip_gain * take.gain`
**bit-identical**. When takes differ one number cannot represent the whole group and they stay.

## `ClipStatePatch::take_gain`

The name carries `take` because it used to be the bare `gain`, and the frontend's "timeline inline
edit / double-click reset" sent the **item** layer value on that key: the write layer and the display
layer became misaligned. In the field this was a pair of mirrored readings: `gain=4.0 expected 1.0`
and `gain=1.0 expected 4.0` (+12 dB and 0 dB each wrong once). A field name that states its layer
makes such misalignment visible while writing code. `alias = "gain"` serves only old frontends and
old projects (see `gain_layer_tests`).

## `flip_direction_source_window`

The non-loop consumption window is `[ss, ss+span)` forward and `[se-span, se)` reversed. Flipping the
direction must derive the new direction's anchor from the **pre-flip consumption window**: in the
derived-window model the stored field of the non-anchored direction does not take part in the
consumption math and may be stale, so flipping the boolean directly makes the consumed content jump
(for example a trimmed clip, after reversing, would play the end of the file that the stale `se`
points to):

- to reversed: `se := ss + span` (the end of the old forward window becomes the reversed anchor);
- to forward: `ss := se - span` (the start of the old reversed window becomes the forward anchor).

Loop fields carry wrap anchors (the engine rises from `mod(ss, D)` forward and falls from
`mod(se, D)` reversed), so the conversion also follows the old direction's interval:

- to reversed: the old forward rose by `span` from its anchor and ends at `ss + span`; reversed
  **falls** from its anchor, so the new anchor is `mod(ss + span, D)`. Taking `mod(ss, D)` would
  descend from the forward start and play another segment below the anchor;
- to forward: the old reversed fell `span` from its anchor and starts at `se - span`; forward
  **rises**, so the new anchor is `mod(se - span, D)`.

Loop anchors are normalized by whole-file wrap: the engine takes `min(se, D)` for a reversed anchor
and then `rem_euclid`, so the stored `se` must already lie inside `[0, D)` or an out-of-range anchor
clamped to D gets the wrong phase. When the media duration is unknown it degrades to computing from
the raw fields (the engine's `rem_euclid` still wraps).

## `split_clip_take_window`: notes are not touched

Invariant PN (see `ClipTake::midi_note_data`): notes are the take's **media content** in
source-domain coordinates; the visible part is selected by the consumption window above, the same
window that selects the audio. So a split **may change only the window, never the notes**. The old
implementation shifted notes into the timeline domain here (right part `-= left_len`) and clipped /
dropped out-of-range notes. That disagreed with the coordinate system of the window derived in the
first half of the same function (source domain): the right part's notes fell entirely outside its
own window and the pitch line vanished; under loop the anchor wrap of `place_note_occurrence_in_loop`
was also out of phase. Moreover the content duration D (for a pure pitch reference, the maximum note
end) changed with the clipping, so every split permanently changed the loop period, and glue could
not restore it.

Leave it to downstream window intersection: `generateMidiCurveFromNotes` (frontend), the MIDI path
of `assemble_pitch_orig_from_cache` and `midi_export` all take the visible content as "notes
intersect consumption window", which is exactly what the first half of this function already did for
audio.

## `timeline_fingerprint_impl`

`plugin_host_changed` makes the frontend refetch the whole timeline (measured 1.9 MB for one clip).
Every notification used to advance `host_version` unconditionally, so "nothing changed in the host"
also triggered a full round trip, and the refetch itself pushed upstream to go around once more; once
the loop closed it never stopped (measured 2 to 4 whole graphs per second, the page heap above 1 GB,
the status bar flashing "loading"). The fingerprint answers one question only: **can the user see a
difference between this timeline and the last one?** If not, no notification: the copy the frontend
holds is already the latest.

Coverage: ids, geometry, track structure, take lists, parameter arrays, scale and tempo. It
deliberately does **not** include `selected_*` and `playhead_sec`: they are pure interaction state,
and the selection event and `get_playback_state` each have their own channel; folding them in would
make "click a clip" trigger a whole-graph refetch.

Why FNV-1a: the question is "do these two **almost identical** graphs differ", so the hash must be
sensitive to "two consecutive versions differ by one or two bytes" and fast enough (it runs on
every notification). A cryptographic hash only costs time here.

Why a render-fingerprint variant exists: one fingerprint serves two readers with different
sensitivity to keys. The frontend sees the presence of a key (a root with an empty `pitch_orig_key`
draws its param line translucent, which the user sees), the renderer does not read keys (the render
input is the curve itself). The render fingerprint therefore excludes those two presence bits: a key
None<->Some jitter (an INVALIDATE round of mismatch, a reload clearing the key before reassembly)
does not change a single curve value, yet it would advance a presence-including fingerprint and queue
a re-render with identical output, making the status bar's "rendering" flash on every playback or
reload (REAPER 23:40:34 measured two whole-mixdown rounds within one beat of starting playback with
bitwise equal max_abs). Curve content changes still advance it, so a real recompute is never missed.

## `ParamSelectionStep`

A stretch both changes curves (producing a `ParamCurve` step) and the selection range, and the
selection is a pure frontend concept (not in `TimelineState`), so the selection snapshot must be
recorded **with the step that produced it**, the same pattern as `HistoryRecord::notes_markdown`
(whose comment explains why "the frontend overwrites with the backend's current value" does not
work).

Why not index by undo depth in the frontend: that bookkeeping needs the frontend to answer "which
step is mine", but it only has an event-driven asynchronous mirror of the depth. A lagging mirror, a
suppressed checkpoint, and the trimming when "a new checkpoint drops the redo branch" all misalign
the position, which shows as "after undo the curve is back but the selection did not return to its
pre-stretch state". Recorded on the record, undo/redo just applies whatever the payload brings back,
and no position inference remains.

The unit is parameter frames: each pair is `[startFrame, frameCount]` (half-open, same shape as the
frontend `ParamSelection` / `get_param_frames` contract). The frame grid is a project-level constant
(`frame_period_ms` is always 5.0), so snapshots are independent of BPM and tempo map: stretch, then
change BPM, then undo still restores the same frame range as before the stretch.

## `HistoryJumpIntent`

Undo and redo look symmetric but restore the two ends of the **step they cross**: undoing a step goes
back to how it looked before (`before`), redoing goes to how it looked after (`after`). An arbitrary
jump (double click in the history window) asks "what does state N look like": the `after` recorded
at that position wins, otherwise the next step's `before` (which is what it looked like before that
step was done). The backend must not guess: on undo/redo both sides of the target may carry snapshots
(two consecutive stretches), and the semantics are entirely decided by the caller's intent, so having
the caller state it is the cheapest and hardest to get wrong.

## `HistoryOp::EditMidi`

Kept because history records of this kind **already exist** (old project files contain `edit_midi`).
Removing the variant would make old projects unreadable: the undo list is persisted, not in-memory
state. New code no longer produces it. The explanation of why the notebook is recorded on each
`HistoryRecord` is in the field docs of `HistoryRecord`.

## `RippleMode::from_persisted`

It is not called `from_str` because that would share the name with `std::str::FromStr::from_str`
(`clippy::should_implement_trait`). The function returns `Self`, not `Result`, so semantically it is
not `FromStr` ("parse failure" is deliberately defined as falling back to `Off`); hence a rename
instead of implementing the trait.

## `SourceFileCheckItem`

It lives in model, not app, because its consumers are `TimelineState::source_file_check_list` and the
comparison logic on the `TimelineState` side: a capability of the model itself, not of the runtime
container.

## `close_track_gaps_moves_from`

The same decision has two call sites: the actor (which holds the timeline) and the host UI thread
(which may only read a **lock-free** clip index and must never take the actor's timeline lock; that
is where the invariant "the host thread does not take the GUI lock" lands). Keeping one copy of the
algorithm makes it impossible for the two paths to diverge.
