# commands.rs

Source: `backend/hifishifter-plugin/src/editor/commands.rs`

Plugin admission and type adaptation for the original GUI commands. Commands use the shared
param / history / waveform implementations and accept no host geometry changes.

## `anchors_host_undo`

Why a separate table: REAPER creates an Undo entry only when the project state really changed
(an empty block, `MarkProjectDirty` and `Undo_OnStateChange` do not create one). These commands
only write the `EditState` authority and the host sees no change, so without writing a `P_EXT`
anchor there is no undo entry and the one-gesture-one-undo guarantee does not exist. Geometry,
import, MIDI item and track operations change host state directly and need no (and should not
repeat an) anchor.

## `MAX_MIPMAP_PAYLOAD`

Why 5 MiB and not 8 MiB: the outbound budget (`RESPONSE_BUDGET`) measures the **whole JSON**,
and waveforms travel as base64 (4/3 inflation) plus quotes and escapes. 5 MiB of raw bytes is
about a 6.7 MiB string, leaving room for the other reply fields.

Why the gate is necessary: an oversized response is replaced **entirely** in `gui::client` by a
generic `native response budget exceeded`, which the frontend can only record as "this level
fails permanently", so the user never sees a waveform at that zoom level again. With the gate
the backend gives an actionable answer (`waveform_mipmap_too_large` plus a suggested level) and
the frontend steps down to a coarser level.

## `mipmap_level_within_budget`

Why a pure function with a closure encoder: the only error-prone part is "how many levels to
step down and when to stop", and it needs material that is truly over budget to trigger (L0 of
332 s stereo is 16 MB; building that in a test is not worth it for one decision). Extracted, a
fake encoder covers every boundary: exactly at the limit, one level over, material with a single
level, and even the coarsest level not fitting.

The in-loop early break exists because `to_binary_level` clamps out-of-range requests to the
coarsest level, so "one coarser" may not remove a single byte; continuing would spin up to the
limit while encoding the whole data each round.

## `MAX_MIPMAP_LEVEL`

The end point of "step down to coarser" and the upper bound of the "requested level" are the
same number. With a literal `2` written in two places, a grading change would edit only one:
the step-down chain would never reach the end in one direction and would request out of range
in the other.

## `dispatch_slow`

Why the signature has no `&EditorSession`: this is a **compile-time** guarantee that slow tasks
cannot touch session state. Timeline, params and history are only reachable through the session;
without it in the signature, out-of-bounds code cannot be written. (The closure entry
`SlowTask.work` relies on discipline, see the module header of `slow_lane`; this by-name
dispatch locks the most common path at the type level.)

`slow_dispatch_target` is separate so a test can prove every table entry has a matching arm
without running it: the benchmark arm builds an ONNX session and runs five real inferences, which
on a headless CI runner takes minutes and can hang in the ORT CPU backend. Before the Intel-macOS
backend was registered it failed instantly and the test looked cheap, which hid the cost for as
long as ORT was broken there.

## `analyze_syllables_batch`

The pure-compute entry on the slow lane: input is an owned snapshot frozen by the actor, output
is a serializable result. It takes the whole request type (not just `TimelineState + clipId`)
because the worker would otherwise look up the Clip / Take / source again, and the version found
need not match the one analysed. Binding identity and snapshot in one immutable value means the
compute phase can never "analyse an old window from a new source".

Why group by source file: GAME's cost is set by inference windows; decoding is only the prelude.
When 52 clips share one 332 s source, per-clip calls would decode it 52 times; grouping decodes
once and merges windows before inference. Each clip is still committed separately and goes
through its own identity gate.

Why progress counts windows, not clips: one inference may cover the windows of several clips, so
per-clip progress would jump when a merged interval ends. The window count is the real unit of
compute, so the frontend sees a monotonic progress bar.

## Export

`EXPORT_CANCEL` is process-wide because export is "one at a time on the whole machine" (the same rule
as the standalone App's `install_export_cancel_flag`): it takes a lot of memory and one cancel must
stop it. `export_audio_to_file` does not support `separated`: stem export would split files per host
track, but "which clip belongs to which track" is only a **projection** in the plugin
(`workspace_timeline_locked`), a different rule from the host's groups / folders; rejecting explicitly
beats exporting stems that disagree with the host. Its render input is the same as playback (PCM +
per-clip params) so export and playback share one mixing math (`RenderInput::mix_interleaved`). In
Capture, geometry and PCM live in capture storage and user curves on the session timeline, and only the
owner reaches both (`ExtensionOwner::capture_render_input`); export requires the curves because the
user takes the product away, and a session that is still loading cannot read the curves they drew:
better to ask for another try a moment later than export audio without edits
(`capture_session_pending`). `quick_export_selected_clips` does not write another renderer: only the
range and target path change, rendering and encoding are untouched. `midi_input_path` does not reuse
`browser_media_path`, which must be inside an authorized directory or have a media extension; the MIDI
path comes from the plugin's own "open file" dialog (`open_midi_dialog`) that the user just used, the
same rule as audio import reading real disk paths, and `.mid` is not in the media extension table.
Absolute paths are still required so a relative path is not read from the process working directory.

## REAPER take pitch <-> HiFiShifter parameter line (one-shot conversion)

The two sides do **not stack**. REAPER's take pitch (`D_PITCH` / `PITCHENV`) is a **source-level**
playback property: measured on real hardware (REAPER 7.85), writing +12 semitones into the take
envelope left a generated 440 Hz test tone in the take FX at 440 Hz, so pitch processing happens at
source level, before take FX. The render an ARA plugin hands the host also lands after that layer (the
source-level layer was measured, the ARA layer inferred plus a field report); the host does not
resample it again. So the material the plugin reads and renders **does not contain** take pitch, which
means `pitch_edit` must be kept as is, and the take envelope only acts on this audio when the plugin is
bypassed / removed, so the two sides are never processed together. Both directions therefore **copy**
and neither side clears the other. The only host value touched is item-level `D_PITCH`: it stacks with
the envelope, and the meaning of "convert to REAPER take pitch envelope" is to make the envelope the
only pitch source on the REAPER side, so it is zeroed after export (import already adds its value into
`pitch_edit`, so zeroing loses nothing).

- `AutoPitchWriteSuppression` is a Drop guard because `import_host_take_pitch` has seven early `?`
  returns; missing any would leave the suppression flag on forever, which shows as "auto write never
  happens again" with no error at all.
- `pitch_bridge_target` must strip the namespace prefix first. The editor timeline ids are
  **presentation ids** (`hfs-ui-{pid}-{n}-ara-item-{guid}`, see `EditorSession::rewrite_ids`) while
  `host_edit_target` recognizes the **bare** host identity (`ara-item-{guid}`). Before, this path passed
  the presentation id straight in, `strip_prefix("ara-item-")` was constantly `None` and the following
  `clip_ids` lookup found nothing, so **both directions failed constantly**; users saw "clip has no
  unique directly bound host take" on every conversion in the field log. `plan_host_edit` always had
  this step and this function had missed it. The take-FX instance claims first: it serves only its own
  take and its inventory has only that item, so "can it resolve this clip" is the most precise test; asking
  the track-FX instance first would hand the clip to the **active take of the same item**, while the
  user's instance may sit on another take, the direct cause of "conversion succeeded, pitch unchanged" and
  "another take was changed".
- `PitchBridgeClip::has_pitch` is a separate fact because "no pitch" and "pitch 0" are the same thing in
  REAPER (no transposition) but two very different things on **import**: importing "no pitch" resets the
  whole pitch line to the original line and every stroke the user drew disappears. The batch scope must
  tell them apart, or "import all clips" is a silent format. It does not look at whether a `<PITCHENV>`
  block exists: the `DEFSHAPE` default is not in `points` (`read_take_pitch` reads only `PT` lines) and an
  envelope with only default values may still semantically have pitch. The criterion is **conservative**:
  seeing no non-zero value means none; better to import one clip fewer (the user can still use strict
  mode on a single clip) than to delete someone's pitch line by mistake.
- `pitch_bridge_rate` is `pub(super)` because the session-side envelope fingerprint
  (`auto_pitch_write_fingerprint`) must use the same rate as export; with two copies of
  `if rate > 0 { rate } else { 1.0 }` a change in one would make "the envelope written automatically"
  differ from "the envelope from one manual click".
- `pitch_bridge_analysis_ready` uses `pitch_orig_key` and not "is `pitch_orig` all zero": all zero may
  mean "not analysed yet" or "analysed, this stretch really has no pitch". The former must not be written,
  the latter must (an empty envelope brings the REAPER side back to "no transposition"). Only the key
  separates them: it describes "which layout the original line was computed for in this round", and
  empty means this round has not finished.
- `pitch_bridge_tolerant`: strict by default. A single clip (timeline right-click) that cannot map to a
  host take must **error**: the user clicked that one and silently skipping is "clicked, nothing
  happened". A batch scope is the opposite: one non-ARA clip among 500 must not stop the other 499.
- `import_host_take_pitch` (direction 1): **not one byte on the host side is changed**; `D_PITCH` and
  `PITCHENV` stay where they are since they only act when the plugin is bypassed / removed and are never
  processed together with the plugin's render. This command used to delete the host-side envelope and
  zero `D_PITCH`, which cost users their own data in REAPER. Batch scope (`tolerant`) has two extra
  criteria: clips that map to no host take are skipped (into `unresolved`) so the batch does not fail,
  and **clips with no pitch on the take are left alone**: importing a "no pitch" clip resets its pitch
  line to the original line, and a batch run would format every clip in the project whose pitch was never
  touched; a single clip keeps strict mode, since the user clicked it explicitly and "reset to the
  original line" is their intent. The auto write-back is suppressed during the import: the command
  changes the parameter line through `write_authority_frames`, the very path that triggers "auto write
  take pitch"; unsuppressed, an auto export would run 400 ms after the import and its `D_PITCH = 0`
  would erase the item pitch offset this command deliberately keeps on the host side. One command = one
  undo step: the old implementation pushed one step per root track so a multi-track import needed three
  undo presses for one click; empty windows push no point since that would leave a "pressed, nothing
  happened" step. The authority is written outside the lock for the same reason as MIDI import:
  `write_authority_frames` takes the timeline lock again, so calling it while holding it self-deadlocks;
  the undo point was pushed above so `false` is passed here.
- `schedule_dyn_orig_for_roots` must be called **before** taking the timeline lock:
  `maybe_schedule_dyn_orig` itself calls `session.timeline.lock()` (see `dyn_analysis.rs`) and calling it
  while holding the lock self-deadlocks, the same discipline as `editor/params.rs`. The plugin needs it
  specially: the standalone App's engine assembles a baseline in `handle_update_timeline` for root
  tracks that "had dyn drawn / the dynamics panel open", while this plugin path **never assembled any**,
  so exported per-frame levels in the plugin were always "unknown", long gaps were always held
  conservatively, and the `dry` and `bridge` modes sounded identical, which would distort A/B
  conclusions directly. The criterion is conservative: `dyn_orig` is the level **after fusing** the whole
  root-track group, not "this take's level": another clip sounding means audible and hold; better to
  interpolate less than to invent a middle tone from nothing.
- `export_host_take_pitch` (direction 2) does **not** clear HiFiShifter's pitch line: take pitch is a
  source-level property and the ARA render comes after it (see above), so the envelope never acts on
  the audio the plugin renders; clearing would only make the user "not hear pitch after converting" (a
  field report). Each side keeps one copy and nothing is stacked twice. "Not analysed yet" and "the pitch
  line is flat" must be separated: when `compute_clip_export_pitch_offsets` returns `None`, or the
  original line is still all zero, the clip's curve would be taken as "flat", giving empty breakpoints,
  and `rewrite_take_pitch` deletes the whole `<PITCHENV>`. A **single clip** keeps that semantics (the
  user clicked it, it is visible, one undo step). In **batch scope** this is not acceptable: one click
  would delete hundreds of envelopes while the report only says "wrote N"; so batch mode first uses
  `pitch_orig_key` to decide "has this round's analysis landed" and skips clips that have not, into
  `unresolved`. `auto` (the input) is the form used by "auto write take pitch": the user clicked
  nothing, they only changed the pitch line, so it is more conservative than manual: a clip without a
  unique take is still skipped, it **never deletes an existing envelope** (an empty point set deletes the
  whole `<PITCHENV>`) and it **does not take over clips whose take has its own `D_PITCH`** (zeroing it
  would silently erase that offset). Auto mode is always tolerant: it is a "write while we are at it" and
  one clip without a unique take must not fail the batch, and clips whose analysis has not landed must
  not be written as empty envelopes. Auto mode skips takes with their own static pitch since export
  zeroes `D_PITCH`: if that take had a +2 semitone item pitch offset (invisible from the plugin side)
  zeroing it would be a silent data loss; skipping lets the user convert manually once, a step they
  clicked and can see. In batch scope, clips whose analysis has not landed are never written: `pitch_orig`
  would be all zero and be taken as "pitch line is flat" -> empty envelope -> **deleting the user's
  envelope drawn in REAPER**. Auto mode does not check the "analysis landed" key: that key is
  **bookkeeping**, cleared as soon as the layout changes, and is not the same as "does this stretch have
  pitch that can be written"; what auto mode really guards against is deleting the envelope the user
  drew in REAPER, and the "empty-envelope guard" answers that directly (by the envelope itself).
  Unvoiced frames must be filled at the export boundary: the renderer's meaning of "this frame has no
  F0" is **no transformation**, while a host envelope is a continuous control signal, and writing 0 per
  frame would make the transposer swing the ratio from +12 to 0 and back at every consonant. The fill
  happens only at the export boundary (see `compute_clip_take_pitch_offsets`); the render side is
  unchanged by a byte. The policy is resolved once outside the loop: recomputing it per clip would read
  the config and four environment variables per clip with an identical result for the batch. The per-clip
  loop logs only at trace: "nothing to write for this one" is a detail and `unresolved` already carries
  the full list. The batch arranges **once**: `UpdateItem` calls back every ARA instance synchronously
  and `UpdateArrange` is costlier (the whole timeline re-arranges); the old implementation called both
  per clip, so 52 auto writes meant 52 full rounds of callbacks and the host playback position froze for
  4311 ms. Now: only the envelope changed (the envelope object exists) -> **no `UpdateItem` at all**; the
  item structure really changed -> one `UpdateItem` per clip; `UpdateArrange` once at the end. The target
  was resolved (and GUID-checked) during collection and is **reused**: between two resolutions the host
  may delete the clip or swap the take, and writing the wrong object looks like "another clip's pitch
  changed". Resetting the item pitch offset: `D_PITCH` stacks with the envelope and its value was folded
  into `pitch_edit` on import. It is skipped when 0: auto mode runs after every edit, and "write 0 once"
  has no effect yet passes through a host API; this only saves that empty write and the semantics equal
  an unconditional write.

## `clip_pitch_data`

Why the plugin must also answer: after analysis the standalone App's backend pushes the curve with the
`clip_pitch_data` event and a satellite window opened late fetches it with `get_clip_pitch_data`. The
plugin's piano roll opens this reference line by default (`showClipPitchOverlay` defaults true) and this
command used to fall into `Command unavailable`, logging one ERROR per mount while the reference line
stayed empty forever. Data source: the curve must come from the **per-clip content cache**, not the
root-track composite. The root track's `pitch_orig` is a **single-valued composite**: when two clips
overlap only one value wins per frame and a pitch reference block covers the original voice
completely, while the param editor wants exactly "each clip's own line", the only information under
overlap and cover. The payload shape matches the App's `build_clip_pitch_data_payload` field for field
(same constructor `pitch_analysis::curve::build_clip_pitch_curve`). A clip with no analysed data is not returned:
while analysis is unfinished the curve would be all zeros and handing it to the frontend lets it cache
"not computed yet" as "there is none", and the reference line never fetches a second time; no payload
equals the App's cache miss. `MAX_FRAMES_PER_CLIP` (120 000 frames, 5 ms each: 10 minutes) and
`MAX_FRAMES_TOTAL`: this runs on the actor thread and a JSON of tens of MB would stall the UI. The
`missing` list: a pull path used to see only "no payload for this clip" and could not tell "clip does not
exist" (wait for geometry) from "curve not computed yet" (wait for analysis), two waits with different
retry cadences; mixed together only a fixed timeout remained. Pull and push share one sequence space
(`emit_seq`): the frontend's version guard trusts only `emit_seq`, and without it a late pull could
overwrite a freshly pushed curve and write `geometry_key` / `emit_seq` as `undefined`, which also
disables the next comparison; the reference line not updating after the user moves / stretches a clip
is exactly this shape (see `clip_pitch_emit_identity`).

## `payload`

Soft limit (`PAYLOAD_SOFT_LIMIT_BYTES`, 6 MiB): the hard limit (`client::RESPONSE_BUDGET`, 8 MiB) can
only return an error when exceeded, and the UI then stays on the last snapshot forever: usable looking,
never updating again. The soft limit makes the same request **degrade** instead of failing: the UI keeps
refreshing and the cost is only that this frame has no waveform preview or MIDI notes. The size is
**estimated** and not measured: measuring would serialize the whole `TimelineStatePayload` first, the
most expensive step, paying twice in the worst case. Only "is it absurdly large" is being answered, so the
dominant terms suffice: `waveform_preview` (an array of 4096 f32) and `midi_note_data` are the only fields
growing linearly with clip **duration**, the rest are fixed-size scalars. The coefficient is larger than
1: an f32 serializes to 8-12 characters in JSON and takes another 8 bytes once parsed to a JS number; a
MIDI note is a five-field object about 100 bytes on the heap. The coefficient is the **parsed** heap
usage since that is what can kill the render process. The decision is made here and not at delivery
because only here is the `TimelineState` available: once it is a `Value`, degrading is impossible.

`params_revision` is the "do the param curves need refetching" version, not the edit generation: pure
polling does not advance `paramsEpoch` while the version is unchanged (so the param editor does not
refetch for an unchanged window), but it **must** include host geometry changes: the original pitch line
is assembled for the current clip layout and after stretching an item it is stale. The old implementation
reused `session.generation` (an **edit** counter advanced only by param writes), so after a stretch the
frontend did not refetch and the dashed line stayed on the old array (symptom one). Geometry is not
folded into `generation` because it also carries "is the project dirty" (`dirty`), and counting a pure
move would make the project dirty out of nowhere. The project name must be truthful: a Capture instance
and an ARA document are two different things and it is the first question when a user reports a bug. The
host audio readout (a language-neutral class) lets the GUI explain a blank clip that "looks usable but has
no content" (`render::extension::HostAudioState`). `history_state`'s `backend` is the discriminator: a local
stack's `label` is an op key (the frontend localizes it as `history_op_<key>`), a host stack's `label` is
the host's own readable string (shown verbatim); without it the frontend can only prefix indiscriminately
and the host string would render as `history_op_Move items` (see `UndoHistoryPanel::labelOf`).

## Neutral values, surface profile, write epilogue

`neutral_param_frames` / `neutral_static_param`: while the session is not materialized (the host is
preparing material / there is no PCM this round), "cannot read the parameters" is a **state**, not a
command error. Returning `Err` makes the frontend record `Invoke failed` (ERROR) and pop an error on the
panel, though it recovers by itself in a second. A neutral value plus `retryable` keeps the frontend at
empty frames and retrying at its own pace, and the log no longer shows that stretch of
`missing host PCM`. `plugin_surface_profile` must answer for itself: the plugin has no Tauri `platform`
module and the command used to fall into the `dispatch` catch-all arm, which sits **after** the load gate,
so during the seconds the host prepared material the frontend got `missing host PCM` (field log
01:40:00.081). The surface profile is a **process-level constant** unrelated to the timeline and has to be
answered before the gate (the same applies to `get_surface_insets`: the plugin has no host window insets,
semantically 0, and it used to fall into "command unavailable", which the frontend logged as a failure of
an ordinary mode query).

`after_write`: this is the common epilogue of **all** curve-write commands and it used to be silent: the
frontend only saw `Invoke failed: set_param_frames` and the plugin side had no line saying what rejected
it. Writes are the hottest path in interaction (once per frame while dragging), so a fixed key limits it:
one line per 10 s with the suppressed count. Success is answered by `result["ok"]`, not `session.error`:
treating a session-level error as "this one failed too" lets one old failure pollute every later
successful write forever, the frontend receives `Err` and rolls back strokes that already took effect and
the user sees "drawn then gone". Session-level errors are now set only by **terminal** failures like
`ensure_loaded` and reach the UI through `get_state`.

`after_musical_context_write` is the common epilogue after the plugin-owned musical context (base scale /
custom scales / scale change points) changes, and the two things must be done together. 1) **Project it onto
the GUI timeline immediately**: `payload()` reads `session.timeline`, which is rebuilt only at the next
`ensure_loaded`; without projection the command's **response** would carry the old `project_scale_notes` /
`tempo_map`, and the frontend applies a response as an authoritative echo (`applyTimelineState` overwrites
unconditionally when `tempo_map !== undefined`), so the user's change would be wiped by its own echo. 2)
**Invalidate in-flight renders**: the scale is part of the render cache key (`scale-signature`), the same
reason `refresh_host_geometry` handles fade changes. The projection itself is **derived** (the truth is in
`settings_store`), so writing `session.timeline` here does not break the "derived things get rebuilt"
discipline; `project_plugin_musical_context_locked` recomputes it after each rebuild. `peaks` returns an
extra `Option` layer because "not ready yet" and "denied" must be different answers in the protocol: the
former is an empty payload (the frontend has a cooldown and bounded retry), the latter is a security
boundary and must be an error; folding both into one `Err` makes the frontend record a transient state as a
permanent failure, the cause of "a newly imported clip needs a reload to show its waveform".

## `dispatch` command notes

- Settings live in the process-level `settings_store`: they belong to the user, not to one ARA document,
  and share a config file with the App; it used to be `session.settings` (one per document, initialized to
  factory defaults), so saves only changed memory and never hit disk.
- `get_about_info` is field-for-field the same as the standalone App: the frontend `AboutDialog` only
  accepts this key set; the plugin used to return `{name, version, host}`, so the version number showed
  wrong, the commit was always empty and the repository link always used the frontend fallback.
- `host_link_export` is async because it writes audio (possibly hundreds of MB): command dispatch and the
  actor loop are one thread, so a synchronous write would leave the UI unresponsive for the whole export,
  while "export, then edit in the standalone App" is the only use of the feature; the result is polled via
  `host_link_status`. `open_log_folder` always returns the directory and file paths because revealing is
  best effort and the frontend can only let the user **copy** the path on failure if it has it.
- `run_vocoder_benchmark` is allowed in the plugin now. It was rejected on the grounds that initializing
  an ORT session can hard-crash on a bad GPU / driver and crashing inside a DAW process takes down the
  user's whole session. That concern is systematically mitigated in the **current kernel** (see the header
  of `vocoder_ort_session`): the global single-flight lock has lease preemption, the smoke test has a
  timeout and disables the EP on timeout, and a failed GPU candidate only logs and moves on to the next.
  What remains is "the driver crashes in `run()`", a process-level fault that the user's next render would
  hit with or without the benchmark. And the benchmark is the **only** way for users to find out which
  inference device to pick; blocking a user-triggered entry that has its own convergence protections costs
  more than it saves. The arm in `dispatch` is unreachable (`lane()` routes it to the slow lane, see
  `SLOW_COMMANDS`, where `slow_lane` runs `dispatch_slow` on its own thread); it exists so bypassing
  `enqueue` fails **diagnosably** and a 31 s inference does not quietly occupy the actor (the very fault
  the slow lane eliminates). `analyze_clip_syllables` is the same: `enqueue` reroutes it to
  `EnqueueSyllableAnalysis` (the actor freezes a snapshot, then dispatches the slow task) and the arm
  stays so bypassing fails diagnosably instead of decoding synchronously on the actor (which would queue
  every edit and host save behind it).
- `plugin_history_barrier` closes a begun-but-unended gesture before host history jumps, or its
  ParamHistory step would commit after the jump and misalign with host entries. `get_timeline_inventory`
  and `select_*` take structure only: the media-write receipt must not materialize the whole host PCM or
  run analysis just to display a new GUID; selecting a confirmed GUI object need not wait for PCM (a pasted
  clip is selected first and audio / waveform are filled in the background); only authorized clips switch
  the source curve and an unready display placeholder never reads the local original file; the host
  playback state does not depend on curve loading, Unsupported / Conflict must still allow observing and
  pausing playback.
- `analyze_clip_formants`: same command name and payload as the App; the audio comes from host-authorized
  PCM (plugins never read local files) and slicing / reversal / downmix share the kernel's
  `formant_cache::analyze_clip_formants_from_interleaved`.
- Read-only status / capability probes bypass `ensure_loaded` and answer **neutral values** during the
  load window. They answer "what progress is there / is this capability present", independent of whether
  the timeline is ready; behind the load gate every poll during host material preparation would get
  `source files are preparing` / `missing host PCM` and the frontend would log an error every 250 ms with
  nothing changing on screen, which the user sees as "the app keeps reporting errors". The two commands
  that read parameters return **retryable neutral values** (the frontend keeps empty frames and retries
  after `retryAfterMs`, logging no ERROR); other commands keep their semantics (a write must fail: writing
  curves into an unprepared session is wrong). `vslib` is a closed-source library the plugin package
  **deliberately does not ship** (see `hifishifter-plugin/Cargo.toml`); answer "not built in + why" so the
  algorithm list can filter it by capability. The inference-device readouts: the plugin shares settings
  and the kernel with the App, so they hold in the plugin too, and none **initializes ORT**
  (`is_available` is a read-only snapshot, GPU / DXGI enumeration is a pure query), so no heavy session
  rebuild is triggered inside a DAW process. The long-analysis progress event channel
  (`pitch_orig_analysis_progress`) normally suffices but an event may fire before the window mounts, and
  the frontend can only poll to recover "analysing clip 3 of 8"; `null` = nothing to report (existing
  contract). The step-down on layer close / root switch makes in-flight GAME inference stop at the next
  checkpoint.
- Tempo map: the plugin accepts the **scale axis only**. The tempo map **is** the storage of the
  "time-varying scale" (`TempoPointData.scale`) and the ActionBar's base scale selector writes the change
  points when a tempo map exists; rejecting it wholesale means no time-varying scale in the plugin, half
  the scale feature gone. BPM / time signature are **host authority** (`render::transport` reads them from
  the VST3 process context, the plugin does not write them); accepting writes would create a second BPM
  truth, and the rejection gives an **explicit reason** rather than `Rejected` / `Command unavailable`.
  The scale is only persisted and not written to `session.timeline`, because that is derived and gets
  replaced whole by `ensure_loaded` and ARA reclaim; the scale truth is in the settings and
  `workspace_timeline_locked` reseeds it every round (see
  `DocumentSession::project_plugin_musical_context_locked`). Host-authority fields **follow the host**
  (the BPM / signature in the payload are never trusted): overwriting rather than rejecting, because the
  UI shows them read-only in the plugin so the payload values are only "the last readout the backend
  sent"; when the host changes tempo during the user's edit they briefly differ and rejecting would lose
  the **scale the user actually wanted to change** (the frontend rolls back the whole tempo map);
  overwriting drops only a value the plugin should never have held, and the difference is logged, not
  swallowed. Writes are idempotent (unchanged content is not written and triggers no reload): one edit
  must not make two undo steps / two re-renders.
- Project base scale: REAPER **has no project key signature** (the scale can only be a HiFiShifter-owned
  setting) while HiFiShifter's pitch snapping, degree rendering and render cache key all anchor to it. The
  command used to fall into `Command unavailable`, graying out the scale selector in the plugin and
  denying the whole scale-dependent feature set. It is persisted because `ProjectState` is
  per-ARA-document and never written: changing only it would reset the user's scale after a project
  switch / restart; the real home is `UiSettings`. The project-level stretch overrides (the "stretch
  algorithm / vocoder Mel stretch" submenu) are supported in the plugin instead of disabled like cache
  clearing, because they control the plugin's **own** audio processing (stretch algorithm, HiFiGAN Mel
  stretch), not a host property; the command used to fall into `Command unavailable`, so the whole submenu
  did nothing when clicked. They cannot just write `ProjectState`: the real effect comes from the
  process-level stretch config (`update_project_stretch_overrides`), and changing only `ProjectState`
  would make the checkmarks readable only after the next render.
- Notebook: the App writes the body into the project file; the plugin has none, so it writes into the
  plugin's own data directory (see `editor/notebook.rs`). It used to fall into `Command unavailable` and
  the frontend swallowed the failure: "notes written in the plugin vanish on reload". It is **not**
  registered as an undo step: the plugin's undo stack records timeline and params only; putting the
  notebook in would make "undo" jump between two authorities, and what the user wants to undo is an edit
  action, not typing. The staged clipboard payload is **not** the App's `ProjectFragment`: what the
  plugin writes to the clipboard was never an App project fragment but "host item state + param seed",
  rebuilt from the host item on paste (see `host_clipboard`); moving the App's `.hsf` fragment format over
  would only produce bytes nobody can paste back, so the bytes `host_clipboard` wrote are read and
  restored unchanged and the paste chain needs no change. `encoding` stays `fragment`: the notebook's
  fence format has only two encodings (`fragment` / `param`, see the frontend `hifiClipBlock.ts` parser)
  and these bytes are **self-contained fragment payloads**, consistent with what "fragment" means; adding
  a third value for the plugin would be a cross-product format change not worth one note. The write-back
  validates the format because the bytes are decoded by the paste chain: accepting anything would turn
  something that "looks like a staged block" into a guaranteed-failing paste. The mini curve is
  downsampled to at most 200 points as in the App (the staged block needs no full precision and tens of
  thousands of frames over IPC are hundreds of KB of waste). `get_runtime_info` reports a summary only: it
  used to call `payload(session, true)`, so one "runtime state" query locked timeline / history / project
  and serialized every clip, coupling a status-bar failure to content loading (and stalling noticeably on
  large projects); the timeline has its own routes (`fetch_timeline` at frontend start and
  `plugin_refresh`), and the App's same command **never** carries the timeline
  (`RuntimeInfoPayload.timeline = None`).
- Clipboard probes (`read_system_clipboard_object`, `clipboard_kind`): this is a probe for "is one of our
  objects on the clipboard"; another process briefly holding the clipboard is normal and reporting it as
  an invoke failure would make the frontend show "temporarily unreadable" as a fault, so unreadable means
  "none".
- `begin_undo_group`: writes inside the group use `checkpoint:false`, so the **pre-group** authority must
  be attached here or undo finds no recoverable snapshot and the whole curve stays in place ("nothing
  happens after right-click reset"). **One gesture pushes one step**: the old implementation pushed two
  checkpoints in a row (once inside `checkpoint_authority_step`, which attaches the pre-write authority to
  the current step, and once explicitly here), so `position` went p -> p+2 with both snapshots being the
  "pre-write" authority; the first undo went to p+1 (the curve came back) and the second to p (**nothing
  changed**): every stroke cost two undos and the second had no visible effect. The label goes through the
  `_as` variant: with only one checkpoint left it must carry the gesture's name or every stroke in the undo
  panel shows `param_curve`. A repeated begin is out of order (the frontend must fold nesting by passing
  the parent lease) and is reported faithfully.
- `set_project_timeline_settings`: the ActionBar grid dropdown and the snap / grid dialog both use this
  command; the plugin used to answer `Command unavailable`, so those controls **looked usable and did
  nothing when clicked**. The time signature is ignored here since it is host authority
  (`render::transport` reads it from the VST3 process context, see `time_signature`) and the plugin does
  not write it, but the frontend puts the **current** signature into the same patch when it changes the
  grid, so the command cannot fail just because it sees one: only the grid part is accepted (when a
  signature really needs changing the UI is grayed out, disabled in plugin mode in `ActionBar`). The grid
  is a HiFiShifter-owned setting with no host counterpart, so it is **persisted**: writing only the
  per-document `ProjectState` would reset it on project switch / restart.
- `export_pitch_to_midi`: the whole chain is a pure transform (read pitch data -> write a file) that
  needs no host write API, unlike "create a MIDI item in REAPER"; the target path comes from the plugin's
  own save dialog (`pick_midi_output_path` in `webview.rs`). It may run FCPE and GAME for minutes, so the
  actor only freezes the timeline and hands it to the slow lane (`Job::EnqueuePitchMidiExport`, see
  [session](session.md)); run on the actor it would stop every edit and every poll. The arguments are the
  Tauri ones, `{request: {...}}`. `preview_pitch_midi_export` only plans and runs in place;
  `get_pitch_midi_export_progress` and `cancel_pitch_midi_export` need no session and answer before the
  load gate, as the other progress probes do, because an export that fills the slow lane must stay
  visible and stoppable.
  `export_midi_take` exports the **polyphonic** content of a MIDI take directly (not flattened to a pitch
  curve); a MIDI take in the plugin is the host item's take and export is a pure data transform (read
  notes -> write `.mid`) needing no host write API; this command was only in the standalone App's command
  table and the plugin fell into "command unavailable", so "Export MIDI" on a MIDI take always failed in
  the plugin though that is the most common next step for that content.
- MIDI import: `import_midi_to_pitch` writes the pitch curves in `params_by_root_track`, the plugin's own
  authority (the same data as the param editor), touches no host geometry and needs no host write API;
  the shared orchestration is in the kernel and is the very same path as the standalone App. Only
  "import to pitch curve" is enabled: `import_midi_as_clip` / `replace_midi_clip_data` build **local
  clips** while the plugin timeline is a projection of the host manifest (`workspace_timeline_locked`
  keeps only clips with an assigned region), so the created clips would vanish at the next host sync. That
  is not "not implemented" but "cannot be done here", hence the frontend gates only the pitch-curve
  import. Failure reasons are handed to the frontend unchanged: `MidiTrackSelectDialog` produces concrete
  messages from these keys (`pitch_requires_compose` / `no_pitch_line_selected` / ...), and wrapping them
  in `Err` would collapse them into a generic "import failed" and diverge from the standalone App. MIDI
  role / audition are **plugin-private** state: the host only supplies notes and knows no "pitch
  reference"; they are stored in `EditState`'s persistent map and projected onto the current timeline, and
  the next host rebuild reseeds them in `EditState::apply`. The full MIDI snapshot the editor needs
  comes from the session since the timeline already projects `midi_take` (with expression) from the host
  manifest; conflict detection uses the hash `edit_midi_take` re-reads on the host thread. The snapshot's
  capability bit is filled **by the plugin side**: the kernel's default is Full (the App's write-back is
  lossless), but here the question is "can the host write back controller events we changed unchanged".
  The criterion is the **read path, not the content**: the old implementation was a function returning a
  constant (`expression_round_trip(_data) -> Full`), so the plugin kept using the `MIDI_GetNote` fallback
  read (reading not a single CC) while telling the frontend the write-back was lossless; now `MidiReadPath`
  answers: only content read from the event table may be written back to controllers. The patch semantics
  of the preview settings: only fields the user actually touched change; omitted fields (timbre, polyphony
  ...) keep their values instead of being reset by `MidiPreviewSettings::default()`, and `EditState` stores
  the whole settings so what was just written is read back, not rebuilt from defaults.
  `read_midi_file_notes` / `read_midi_file_summary`: "import from file" in the plugin is the same menu item
  as in the App, and implementing only one side would make the same command work in one form and fail
  silently in the other; the parser is shared with clipboard paste (`parse_smf_to_take`). The drag-drop
  ghost is UI-only and independent of the host; implementing only one side would leave the plugin's ghost
  at the fallback width forever ("it got longer after dropping in"); parsing and caching are in the core and
  are the same path as the standalone App. Request shape: there is only one (the frontend sends
  `{ clipId, takeId, update, keepIndices, expectedContentHash }`); the old implementation read
  `input["pitchSource"]` / `input["enabled"]` while the frontend sent `input["update"]`, so the command
  returned `ok:true` and **not one byte of state changed**; the whole request is deserialized first and
  goes through one `PitchSourceUpdate`. Parsing a file or the clipboard never touches the timeline, so
  those steps run before `ensure_loaded`: when the host is not ready the dialog must still list MIDI
  tracks (otherwise "Import MIDI" gives an unrelated host error).
- VocalShifter file clipboard (`paste_vocalshifter_clipboard`): not on the slow lane since parsing is
  capped at 64 MiB, real files are a few hundred KB and the mapping is in-memory computation, while the
  authority write has to be on the actor (it reads the timeline, pushes undo points and publishes derived
  views); splitting into "slow lane computes a plan + actor writes" would only add two thread boundaries
  to a millisecond operation.
- `stretch_track_linked_params` ("lock param lines while stretching" time-domain mapping) is called
  **unconditionally**: the frontend always sends it at the end of a clip stretch gesture (see `params.ts`).
  It used to fall into `Command unavailable`, so after a stretch the param lines did not match the clip
  length and the failure left one log line: the user saw "stretching is broken". It only changes HFS's own
  param curves and touches no host geometry, so it works fully in the plugin. In ARA mode the kernel's
  geometry transaction (`GeometryOp::Move/Stretch`) did the work; mapping the local arrays again would
  double-map projected curves (offset / truncation / defaults). The command is kept for the standalone App
  and old frontends and is an explicit no-op in the plugin.
- Group B commands (`get_clip_linked_params`, `convert_clips_to_pitch_reference`, cache clearing, ...) need
  **no host API** (criterion, see plan section 10: **read PCM only + write only plugin state or a
  user-chosen file**); on ARA-only hosts they mean exactly what they mean in the standalone App, and
  before they fell into `Command unavailable`, leaving whole blocks of frontend controls unusable. Cache
  clearing: the plugin has **no** cross-session render / waveform cache (they vanish with the process), so
  this is an explicit success no-op instead of "command does not exist": the frontend keeps one menu item
  and one success path and the user never sees a failure pointing at a feature that does not exist.
  `save_synthesized`: the plugin's render output **is** the synthesized result, so it shares the project
  export path. Export audio: the plugin can do it because ARA has **no role restriction on audio reads**
  (`ARAInterface.h:1784-1789`), the authorized PCM is already in the render input
  (`RenderInput::sources`) and the encoder is in the kernel; the path touches no host geometry and needs
  no host write API, so it holds on ARA-only hosts too. This was the biggest item of "feature gaps": the
  standalone App could always export processed results, while the ARA version had **no** such path, and a
  user who finished processing in Cubase could not get a file out. The export dialog defaults take the
  first user-authorized directory as the output directory (else the home directory) since the plugin has
  no "project file".
- `get_waveform_mipmap_binary`: step-down happens in the **backend**, not left to the frontend. The
  outbound budget (8 MiB) never reaches the frontend: an over-budget response is replaced whole by a
  generic `native response budget exceeded`, and the frontend can read nothing but "this level failed", so
  it records the level as a permanent failure and the user **never sees a waveform at that zoom level
  again**. A 332 s stereo source at L0 (divisor 16) is 14.7 MB of binary, 19.6 MB after base64, so it
  must exceed. The old approach answered with a dedicated error code so the frontend could step down;
  that path **goes through** the frontend's failure channel (`[cmd] ... failed (actor)` one WARN and
  `Invoke failed` one ERROR) although what the user sees is "the waveform appears at a coarser
  resolution". With the step-down here the normal path produces no error at all. The payload is
  self-describing: each binary carries its own `level` and `division_factor` header (see
  `to_binary_level`) and consumers always scale the time axis by the divisor in the header, so getting L1
  for a requested L0 is only coarser, never misaligned. When even the coarsest level does not fit there is
  no "suggested level" left to give (the step-down is done and another one would return the same data);
  the frontend records that level as a terminal failure instead of retrying one level forever. The step-down
  must leave a trace, but only once: otherwise "this material never gets a waveform at L0" would show up as
  "why did it get blurry" with no line saying we stepped down on purpose.
  `get_waveform_mipmap_binary_batch`: a **per-source result array** and not a path -> data map, because a
  map has no place for "what happened to this one": a source that is not ready can only be an empty
  string and a source that is rejected (unauthorized / unreadable) can only be thrown for the whole batch,
  so any single hard error would send every other path of the batch back to one-by-one retry,
  manufacturing its own fault, and the frontend would read nothing but "the batch failed". Each source now
  carries `ok` / `pending` / `error` and the caller updates per source; one bad source affects only
  itself. `pending` and `error` must stay apart: the former is transient (the host has not authorized this
  freshly imported source / peaks not computed, the frontend has a cooldown and bounded retry), the latter
  is terminal and must not be retried. Batches are cut by **byte** budget and not by source count: 64
  sources x 3 levels would also break the outbound budget, and an over-budget response is replaced whole by
  a generic error so **every** source of the batch degrades to "loading". The batch shares one raw byte
  allowance, and the overflowing entries answer `pending: true` (plus a suggested retry interval) so the
  frontend continues on the next beat. A hard error is recorded on that entry only and `pending=false`
  tells the frontend **not** to retry.

## Tests

- `status_probes_answer_before_the_load_gate`: the regression in executable form of the field report. The
  read-only probes (`get_syllable_analysis_progress` / `get_pitch_analysis_progress` / `get_vslib_status`
  / `get_onnx_status`) answer "what progress is there / is the capability present", independent of whether
  the timeline is ready; behind the `ensure_loaded` gate they would return `source files are preparing` /
  `missing host PCM` on every poll while the host prepares material, which the frontend logs every 250 ms
  with nothing changing on screen; that stretch of `missing host PCM` in the field log was this defect. The
  fixture's material is too small for `ensure_loaded` to fail on the spot, so the "waiting window" cannot
  be reproduced; the test uses a **stronger** criterion instead: close the session (every session-dependent
  command must then fail) and the four probes must still answer, which proves they sit **before** the
  gate, and whoever moves them behind it turns this test red at once. The second half checks the order in
  the source: answering only shows that they do not touch the session, while what must be pinned is that
  they come before the `ensure_loaded` gate.
- `export_*` request tests: path resolution must send both request shapes (`projectOutputDir` +
  `projectFileName` from the export dialog, `projectOutputPath` from the other call path; see the frontend
  `AdvancedExportRequest`) to the same file, or "preflight says no conflict while the export writes
  elsewhere". Separated export must be rejected explicitly instead of quietly exporting stems that
  disagree with the host's.
- `the_project_scale_can_be_set_and_survives_a_restart`: the two things are tested together because
  REAPER has no project key signature so the scale can only be owned by HiFiShifter, while the plugin's
  `ProjectState` is per-ARA-document and never written; changing only it would reset the user's scale
  after a project switch / restart and the render cache key and degree rendering anchor to it.
  `project.base_scale` is only the GUI value while the kernel's render anchor is
  `timeline.project_scale_notes`; changing only the former is "displayed as Gb, rendered by the kernel in
  C". The key assertion: the plugin's `TimelineState` is rebuilt as a whole on every ARA reclaim
  (`ara::mapping::ara_document_to_timeline` carries only tracks / clips / bpm / project_sec), so it must
  verify "still Gb after the rebuild"; testing only "changes right after the edit" tests the state before
  it gets washed out.
- `the_tempo_map_keeps_only_the_scale_axis`: the tempo map is the storage of the "time-varying scale",
  and the plugin used to answer `Command unavailable` to the whole group, so "the scale feature is fully
  retained" was half false; conversely, accepting the BPM too would create a second BPM truth (the host is
  that truth).
- `export_pitch_to_midi_validates_the_output_path`: one of the few plugin commands that **writes the
  user's disk**; path validation is its only boundary and neither call site (timeline menu, piano roll)
  validates again, and a gap would let the command decide for the frontend where to write.
- `notebook_write_clipboard_payload_rejects_foreign_bytes`: it must reject **before** writing the
  clipboard: the written bytes are later decoded by the paste chain, and letting arbitrary bytes through
  would turn something that "looks like a staged block" into a paste that must fail, while the clipboard
  has already been overwritten and the user's original content cannot come back. Only the rejection paths
  are tested because the positive case writes the real system clipboard, a matter of the local
  environment and not for a unit test.
- `midi_import_writes_the_curve_but_never_a_local_clip`: "create clip" must be a refusal and not
  silent. The plugin timeline is a projection of the host manifest (`workspace_timeline_locked` keeps only
  clips with an assigned region); letting it pass would make the command succeed while the clip disappears
  at the next host sync, a worse result than an error. The assertion pins the reason behind the frontend
  gate (`canImportMidiAsClip`) in backend behavior. It reads the authority and not `get_param_frames`: that
  read entry projects **project frames** back to the source domain and needs an analysis baseline, the
  fixture has none, so it constantly reports `analysis_pending` with zeros, which tests the analysis gate
  and not "MIDI import wrote the curve"; only the authority says whether it was written. The authority is
  indexed by host root-track id while `get_timeline_state` gives ids in this view's namespace, and looking
  it up by the latter never finds it (this once made "the import really did write" look like a product bug).
  The fixture track has neither synthesis nor a pitch algorithm, and writing a curve requires the target
  track to read it, so it is enabled through the normal GUI path first.
- `host_api_free_commands_are_dispatched_in_the_plugin`: these commands need **no host API** (read PCM only
  / change only the plugin's own params / write only a user-chosen file), so on ARA-only hosts they mean
  the same as in the standalone App. They used to land on the catch-all error, making the frontend's cache
  clearing, pitch reference and param clipboard blocks wholly unusable: the user saw "the plugin is
  incomplete" while the root cause was just that nothing dispatched. The fixture has no renderer
  assignment, so the timeline is empty and the call must land on `clip_not_found`, which proves dispatch
  works (the session accepts the command and looks up the clip on the timeline; the two outcomes differ only
  in data); quick export without a selected clip must be refused **explicitly** rather than export an empty
  file.
- `a_pending_import_source_is_not_an_authorization_failure`: field original shape: REAPER File -> import
  audio, the item is built at +89 ms, the waveform request arrives at +358 ms, and the host publishes the
  region only at +299 ms. The old implementation reported "not its turn yet" as "this source does not
  belong to this session", the frontend recorded that error as a permanent failure and the waveform stayed
  empty; the user's words were "it recovers only after reloading". `an_unknown_source_is_still_denied` is
  the security floor: paths unrelated to this session are still rejected, so JS cannot read local files
  through this path.
- `a_batch_reports_each_source_separately`: it matters because one import triggers one `batchPreload`
  and the same batch usually has other clips; before, any one path propagating with `?` failed the whole
  batch and the others retried one by one, manufacturing its own fault.
- `a_oversized_mipmap_degrades_to_the_coarsest_level_that_fits`: field original shape: a 332 s stereo
  source at L0 is 16 MB of binary; `get_waveform_mipmap_binary` answered `waveform_mipmap_too_large` so the
  frontend would step down, and the log showed `[cmd] get_waveform_mipmap_binary failed` (WARN) together
  with `Invoke failed` (ERROR) although the user saw "the waveform appears at a coarser resolution": one
  successful step-down recorded as two alarm levels. A fake encoder is used because the real boundary needs
  16 MB of material to trigger, and the decision (how many levels to step down, when to stop) is the only
  part that can be wrong; extracted as a pure function, these boundaries can be pinned directly. A request
  that already fits must not step down (one more level throws away resolution for nothing), exactly at the
  limit also fits (the check is `>`, not `>=`). With a single mipmap level the loop must not spin:
  `to_binary_level` clamps an out-of-range request to the coarsest level, so "one coarser" returns the
  **same** data; without that stop condition the loop would go all the way up to `MAX_MIPMAP_LEVEL` and
  encode the whole 16 MB each round with identical results. When even the coarsest level does not fit, the
  level stops at the coarsest and the data stays over the limit, from which the caller reports a terminal
  error.
- Pitch bridge tests: both directions must find the host take from the **presentation id** (the editor
  timeline ids carry a `hfs-ui-{pid}-{n}-` prefix, see `EditorSession::rewrite_ids`, while
  `host_edit_target` takes the **bare** identity `ara-item-{guid}`; with the stripping missed,
  `pitch_bridge_target` fails constantly and both directions become "clicked, nothing happened + clip has
  no unique directly bound host take", while the menu, capability bits and command dispatch all look
  normal). Export must not clear HiFiShifter's pitch line (take pitch is a source-level property and the
  ARA render comes after it, so the envelope does not act on the audio the plugin renders; clearing only
  makes the user "not hear pitch after converting"), and the "reset the item pitch offset" half is pinned
  too: `D_PITCH` must be zeroed. Import must not delete host data: `PITCHENV` and `D_PITCH` act on that
  audio only when the plugin is bypassed and do not stack with the plugin render; import is a copy and
  does not move REAPER-side things away. The fill is reversible: imported envelope values on frames with no
  original line must be **skipped**, not written back as fill values: export fills consonant offsets with
  neighbour values (so the host's continuous control signal does not jump), and if import did not skip
  those frames an export -> import round trip would leave a transposed pitch line on consonants the user
  never drew, **with no UI to see it**. Two import paths block this with `pitch_orig > 0`: this command
  (the per-frame criterion in `commands.rs`) and the pending fallback (the `pending_pitch_offset`
  application in `schedule.rs`); this test pins the former. Warm-up is required: the first host-identity
  resolution rebuilds `ui_tracks` and reinstalls the derived param cache by baseline, which would wipe the
  injected values and make the test depend on thread timing (inject -> rebuild -> command reads all zeros);
  geometry must be written **after** the warm-up or the rebuild restores the host `D_LENGTH` (4 samples ->
  1 frame) and the test degrades to "import one frame". The retries exist because the fixture has no
  analysis baseline while the session actor reinstalls the param entry from the document view every
  100 ms: when that interrupts between injecting the original line and running the command, this round is
  computed as "no original line" and skipped; in a real environment the original line is published by
  analysis and not wiped like this, so the retry only lets the test judge "is the import chain working"
  without betting on the timing of two threads.
  Batch scope: an id that does not exist on the timeline must not fail the batch while strict mode must
  error (the same code with two behaviors is only held by paired assertions: tolerant mode is what makes
  "all clips" usable since the project may be changed by the host mid-command and a clip deleted, while
  strict mode is the correct semantics for one clip: the user clicked that one and silent skipping is
  "clicked, nothing happened"). The order matters: the fixture writes `pitch_orig` straight into the derived
  cache and the command refreshes the document on the host thread (the cache is rebuilt from the
  authority), so the call that **needs to read that pitch** must go first, while the strict call fails at
  collection on the unknown id and never reads the param line; only "who was skipped" is asserted, not "how
  many frames were written" (that depends on a thread race, and the skip list is independent of the param
  line, which is what the test pins). A clip on the timeline without any host take bound (deleted by the
  host, or from another instance) must be reported in `unresolved` in batch scope instead of failing the
  batch; separate from the previous test because that one walks the "id not on the timeline" branch (the
  clip is not found already at collection) and this one the "clip exists, host identity resolution fails"
  branch: each path has its own failure point and merging them into one test would put the assertion on
  whichever hits first. Batch import must not treat "no pitch on the take" as "pitch 0": the import is
  `pitch_edit = pitch_orig + take pitch`, which for a take without pitch degenerates into "reset the pitch
  line to the original": for one clip that is the intent the user clicked, for "all clips" it erases in one
  go every edit in the project whose pitch was never touched. `single_take_chunk` has no `<PITCHENV>` and
  `D_PITCH` is 0, the shape of most real clips. Without the guard the clip would be processed normally
  (frames skipped because there is no original line) but **would not** appear in `unresolved`; being on the
  list shows that "no pitch on the take" was recognized and skipped. Batch export must not treat clips whose
  analysis has not landed as an all-zero curve: an all-zero curve gives empty breakpoints through
  `build_take_pitch_points` and empty breakpoints mean deleting the whole `<PITCHENV>`; a batch run would
  strip every not-yet-analysed clip in the project of the envelope the user drew in REAPER while the report
  says only "wrote N". The criterion is `pitch_orig_key` and not "original line all zero": all zero may also
  be "analysed, this stretch really has no pitch" and writing an empty envelope there is **correct** (it
  brings the REAPER side back to no transposition).
- Reference curve tests: the reference-line command's curve comes from **this clip's own content cache**
  and a clip not analysed returns no payload (see `clip_pitch_data`). The pitch cache is **process-wide**
  while the fixture's source id (`ara://source`) is shared by dozens of tests: seeding a cache entry under
  the default identity would leak "this content is already analysed" to every test with the same source,
  and such failures appear and disappear with scheduling order, the hardest class to track down; so every
  test gives itself a content token that belongs only to it. The cache is keyed by `(content identity,
  consumed window)`, so after a geometry change the old cache can never hit again; to test "a geometry
  change takes a new sequence number" the new geometry needs a cache too, or the command returns no payload
  at all for "the curve cannot be computed" and what is tested is not the sequence semantics. Pull and push
  share one sequence space (I6): window validation only answers "does this description match the current
  geometry" and cannot answer "is this one older than what the frontend holds"; two channels each sending a
  curve with **the same window** but older content would both be accepted by the window comparison; the
  sequence number is the only ordering reading and it holds only if **both** channels carry it, which the
  pull used to not do, so the version guard was completely ineffective on it. When the geometry changes the
  pull must take a **larger** sequence number and the window follows the new geometry (I7).
- Lane tests: the slow-lane table is the **only** truth of dispatch; adding an entry to the table while
  forgetting the `dispatch_slow` arm would give the caller "command is not dispatchable on the slow lane",
  an error that appears only when the user clicks; let it appear in the test first. Syllable analysis is a
  compute task the actor dispatches after freezing a snapshot, so it bypasses the pure-function entry of
  `dispatch_slow` but must still count as slow, or `enqueue` would put it back on the actor. The benchmark
  runs 31-134 s: on the actor it used to run synchronously and every edit, every poll and the host-save
  flush of the same queue expired, the user seeing a string of `editor request N expired without a reply`
  and an unresponsive editor. The param-block four-command test checks that the plugin actor really takes
  them (no `Command unavailable` in VST/ARA) and that queries / merged writes do not alter param curves.
