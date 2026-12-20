# capture.rs

Source: `backend/hifishifter-plugin/src/render/extension/capture.rs`

The Capture path of `ExtensionOwner`: building the render input from the capture store and the editor
session, preparation jobs, the output arbitration (`capture_output*`, rung latch, output token) and the
diagnostic readings (`[click]`, `[capture] pass`, `[capture] clock`, snapshot readout). This page holds the
rationale that used to live in the source comments.

## Click readout windows

- `CLICK_READOUT_WINDOW` (5 s): unattributable readings describe content, not faults; a person reading the
  log asks "is there anything abnormal in this stretch", and 5 seconds matches the scale of one render. The
  strongest entry of the window is kept with its position, so a larger window loses no localization.
- `CLICK_BLAME_WINDOW` (1 s): the evidence has to answer "at which second was this click". The shorter the
  window, the more positions stay in hand, while 1 s still squeezes a systematic "every block is hit" defect
  into one counted line.
- `CLICK_READOUT_QUIET`: when the last click of a render lands at the end of a window it would vanish with the
  session before the window ends, and "was the last click audible" is the most frequently asked question.
- `ClickReadout` merges instead of rate limiting: rate limiting drops all positions after the first one, and
  hunting a click needs positions. Merging squeezes N entries of one window into one line but keeps the full
  reading of the strongest one: the count answers "how many", the body answers "where".

## `CONTEXT_SUMMARY_MS`

The dedup key of the `[capture] ctx` line excludes the position (the position keeps moving, so deduplicating
by the whole line would print one line per block; it was 10162 of 26617 log lines in the field log). The
position is the column the user actually wants, so a line is repeated periodically when the shape is
unchanged: 10 seconds is enough to see "the host pins the position at 7.375 s" without flooding.

## `capture_render_version`

There must be exactly one implementation. The version gate (`capture_prepare_job_inner`), the offline
readiness reading (`capture_offline_ready`) and the idle pre-check (`capture_render_up_to_date`) answer the
same question, "does this input still need preparing". With three separate bit expressions, forgetting one
when the version key changes makes the pre-check disagree with the real gate: a round that must recompute is
skipped (the user hears old curves) or one that need not is idling. The reason for the `with_curves` bit is in
the docs of `capture_render_input`.

## `capture_render_input`

Why a separate implementation of preparation exists: the first thing `prepare_job` does is fetch the ARA
document and return an error when it cannot, while a Capture instance never has a document, so for it that
path means "never prepare, therefore always silent". `RenderInput` is reused: the Capture projection produces
exactly `(TimelineState, Vec<AraPlaybackRegion>, sources)`, the same types as the ARA path (see
`capture::CaptureStore::render_input`), so validation, rendering, compression and the two-rate publication are
the same code and Capture needs no second render path.

Only the owner can reach both sides: geometry and PCM are on the capture store, user curves on the editor
session. Playback and export share this one input, so drift of the "exported audio differs from what you
hear" kind cannot happen. The session's timeline is preferred because it carries the user's parameter curves,
which are the entire content of "processing" in Capture mode; the capture store's timeline (geometry only)
would turn "changed the pitch but nothing recomputes" into a silent failure: the UI changed, the sound stayed
old.

Why "with curves or not" is returned: when the session is not loaded yet the geometry has no user curves and
`edit` is always 0. If the caller counted that as "prepared", the version would not change when the session
loads, the render would be skipped, and the user would never hear the curve they drew (see the version gate in
`capture_prepare_job`). `require_curves` decides whether to abandon this attempt while the session is loading:

- `true` (offline export / bounce): abandon. It is a one-time opportunity, and publishing a result without the
  user curves bakes "the edit did not take effect" into the product, where the user will never notice.
- `false` (realtime playback): publish as usual. Playback has countless chances and "publish nothing" would
  mean always passing through (the user report "with the window closed there is no processed result"). The
  `with_curves` bit in the version makes the render recompute once the session loads.

The publish generation (`timeline_revision`) is used rather than the edit generation: rendering reads the
published timeline, and `generation` only advances in `mark_dirty`; some commands change curves without
marking dirty (`convert_mix_param`), and relying on `generation` alone would leave such a change without a
version change, the render skipped and the curve never taking effect.

Content identity follows the PCM: Capture's analysis cache key reads `content_id` first, and the content hash
is also written into the clip's content fingerprint so "same take number, different content" always misses
and "same content, different take" always hits. ARA fingerprints are handled by `refresh_source_fingerprints`.

An old warning text here was wrong: it claimed the material domain starts at project time 0, while for a
project whose clip starts at 28.000 s the material domain starts at 28.000 s. Only negative project time
(`start_sec < 0`, pre-roll, which the host timeline does not contain) is trimmed. A wrong comment makes
"clamp to 0" look intentional, and it is precisely the cause of "whole segment offset with a non-zero start".

The parameter curves map is empty on purpose: Capture's curves are in the timeline (the timeline is the
parameter authority), so `mix_interleaved` takes the "synthesize directly from the timeline" branch. ARA needs
a graph projection because its timeline is rebuilt by the host every time and clip identity derives from the
region key; Capture has no such problem (see the first branch of `render/input.rs::mix_interleaved`).

## `capture_session_pending`

The session exists but is not loaded yet (window just opened, the actor is reading from disk / building the
model). It is not "no session": "no session" means the user never opened the window, there really are no curves
to read, and rendering as usual is right. "Session exists but not loaded" means the user has curves that cannot
be read yet, so this round must be abandoned: publishing a result without curves would be baked into the
product by the host (offline has one chance), while the next tick can already get the curve version. These two
states used to be merged into one "no session" branch (`with_curves = false`), so rendering published a
product without the user's edits while "the window had been opened and the actor was loading", and the user
heard "my edits did not take effect". A failed session creation is terminal, not "still loading": it takes the
"no session" branch so offline rendering does not wait forever for a load that never comes.

## `capture_prepare_wants_curves`

Realtime preparation after offline blocks must carry curves too: the host may enter offline preview with setup
mode 0 (VEGAS's "apply non-realtime event FX" is one example), so looking at the setup mode alone misses it.
`offline_pass_active` is set by the first mode=2 block, after which the actor's normal preparation must use the
`require_curves` version and must not publish a "geometry only" snapshot. It is its own method because the idle
pre-check (`capture_render_up_to_date`) must agree exactly with the `require_curves` decision at execution; a
single definition prevents "pre-check says idle, execution says wait" from drifting.

## `capture_offline_ready`

`capture_session_pending` only answers "is the session loading". The version gate must also confirm the
published snapshot belongs to the current `(take, edit, with_curves)` combination; otherwise clicking "OK"
right after editing a parameter line bakes the previous curves into the product.

## `capture_render_up_to_date`

Why ask at the door: the sources of render requests only know "ask once" and not whether the resulting round
has any work: the audio thread's `render_wanted` latch, the unconditional set after a reload, and so on.
Without this gate an idle round would also send `playback_rendering_state {active:true}` and spawn a worker,
flashing "rendering" in the lower left at the cost of a whole thread round trip. With the playhead parked
outside the material (project 0, take at 33 s), ACID Pro was measured showing a constant flicker every 100 ms.
The UI's criterion should be "a round that really produces a result is in progress".

It shares an implementation with the version gate of `capture_prepare_job_inner` because both answer "does
this input still need preparing" and separate code must drift (see `capture_render_version`). The return value
is conservative ("not idle") rather than optimistic: this only saves cost and carries no correctness. A missed
idle verdict means the round executes as usual and the version gate there still protects it; a wrong idle
verdict skips a round that was really needed and the sound stays on the old version. So the verdict may only
miss (return false), never misjudge.

The full input is not built because the version key only depends on three atomic/locked readings; building the
whole `RenderInput` (timeline, source table) just to compute a version number is a copy paid on every idle
pre-check. An empty timeline is counted because there is a gate before the version gate that returns on an
empty timeline (that input does not advance `capture_prepared`); without counting that branch a session with
an empty timeline would never be "idle" here.

## `capture_prepare_job_inner`

The extra `sync_raw_tape()` is a fallback: the command path (`request_capture_reload`) only runs on user
actions, and sessions that restore a take from component state do not pass through it; it is idempotent.

A session that is still loading publishes nothing this time (see `capture_session_pending`): offline rendering
has one chance, and publishing a result without user curves bakes "the edit did not take effect" into the
product. Returning Ok makes the caller keep waiting (see the retry loop of `prepare_offline_until`).

Version gate: it is driven by both the UI timer and commands, and without it one 8 second synthesis would be
queued hundreds of times. The version must include the edit generation (taking only the take would never
recompute after a parameter change), and also whether the timeline has curves: when the session is not loaded
the geometry has no user curves (`edit` is always 0). Counting that as "prepared" would keep the version
unchanged after the session loads, skip this render, and the user would never hear the line they drew. Encoding
the fact in the version makes the version change as soon as the session loads, so exactly one extra render is
added, while no repeated recompute happens before it loads.

The render time and the input are logged once per version change and never on the audio thread (same
discipline as `[capture] prepared material`). "One click at 0.4-0.7 s after playback start" has two candidate
causes (start window versus the processed result arriving late) that this number separates: if `render_ms` is
the same order as the time the user hears, that stretch is "material is there, result not computed yet"; if it
is far above 0.7 s, the 0.4 s can only come from the start window. This line is a decision experiment that
precedes any code change: misaligned rendering has two independent causes that have exactly the same shape in
the product (the output read position is wrong, in the feed-domain timeline, see `FeedTimeline`; or the
snapshot's source window itself starts at an offset, `source_start_sec > 0`), and only "what did this render
actually feed" separates them.

Nothing renderable this round: the `clips.is_empty()` gate above catches the commonest shape and this covers the
degenerate case "there are clips but none falls into the render window". Publishing an empty snapshot would make
the processed result vanish as a whole (the playback side reads 0 per sample), so nothing is published: the
version stays and the next round retries.

The audio thread chooses between processed result and raw tape by the take correspondence (see
`processed_ready`); it is only updated after a take switch, so the window in between is covered by the raw tape.

## `note_tape_coverage`

Per-source details are not printed: a take usually has one source, and when there are holes what one really
wants to know is "how many holes, how many frames in total". With zero sources (all of them "whole" as on the
ARA path) the line does not appear, which is the right way to say "there is no hole to talk about".

## `capture_output`

Why an enum: "what do you hear when there is no material" used to require the reader to stitch the early exit
of `capture_stage` together with the later branches in `vst3`. Converged into one value, every branch can be
asserted separately, and "silence" keeps only one meaning, "there really is no material".

`capture_output_with` is the four-layer arbitration (the fix point of problem 3). The old implementation first
asked "is it recording", a criterion that exits early on Resting, then read the processed snapshot of the
previous take whenever there was material, so the first 250 ms of "stop -> play again" always played the cache
of the previous round. The criterion is now the capture generation:

1. this generation, this block has authority to advance (transport_active / start_window / Start|Rolling) means
   it is this pass's input: output `Recording`;
2. this generation, already paused (Paused): playing it back is only allowed if this pass has recorded something,
   otherwise `Recording`;
3. a late block of an old generation cannot decide for the current one; with authority to advance it is still
   `Recording`;
4. without block evidence only "standby" (nothing written yet in this generation) may audition the previous take.

An ARA instance never takes this path: its material is authorized per region by ARA and "silence outside the
range" is the existing semantic of that path (the host's own sound has been replaced by ARA). This check must
precede arming: once the mode is ARA, no Capture verdict applies.

The armed path has no "read an old take" branch, which is the core of problem 3: when stopping and playing again
within one capture session the capture epoch does not change, so the old implementation legitimately returned
the processed snapshot of the previous take and the first 250 ms of the new pass always played the cache of the
previous round. The authority is now the transport generation: every block of this pass only listens to the
input. `capture_candidate_output` is only allowed for unarmed callers: reading an old take belongs to standby
audition only, and violating that brings back problem 3.

## `clear_rung_latch`

The latch means "this pass plays only one source", and "this pass" presupposes that the content did not change.
After a take switch, the `Raw`/`Processed` latched in the previous pass points at other material; reusing it
would cover the new performance with an old recording.

## `latch_rung`

Why latching is required: the old implementation re-arbitrated every block, so `Raw -> Processed` could happen in
the middle of the music, exactly when "recording just finished and the background synthesis just completed", i.e.
0.4-0.7 s after the user starts playback. One source switch is one click, and it is not caused by anything the
user did wrong. After latching, one pass has one content source; a switch can only happen at a pass boundary,
where it restarts anyway (the first block goes through `Seam::FirstBlock` / `Seam::FadeIn`).

Cost and why it is worth it: if a pass happens to start playing when "the processed result is not computed yet",
it plays `Raw` throughout (the original capture, still the content of this take, only unprocessed). The user
hears "this pass did not take effect", not "it suddenly switched halfway": the former is explainable and
retryable, the latter is not. The real solution is a watermark render so the processed result is ready before the
playhead (plan section 4.2.8); after that lands the cost disappears.

Rungs not latched: `Untouched` (a bound ARA instance never takes this path) and `Recording` (recording must pass
the input through, and it itself implies a new transport, so the latch is cleared and the pass after recording
selects again). Without block evidence (offline / prefetch / legacy test entry) there is no latching: their
output is played later and "the transport state now" does not apply. While armed there is no latching either:
every block during arming is this pass's input, and latching an old rung would only carry the previous pass's
content source into the new one.

## `output_token_for`

A new processed version (curve edit / take switch) needs de-clicking too. Why `Untouched` is also keyed into the
generation: the output arbitration of a bound instance is always `Untouched` (it uses the existing snapshot path)
while the token stored by `capture_stage` only contained the "kind". So when the snapshot was published for the
first time (before that it wrote zeros per sample) or switched version, the token stayed unchanged,
`apply_output_declick` decided "there is no switch", and the user heard a hard cut from zero to sound. Keying the
generations of the publishers lets the ARA seam get the same 1.3 ms fade. Both publishers are keyed because what is
actually read is `snapshots[snapshot_index_for_rate(...)]` (48 kHz and multiple-rate projects read index 1);
keying only index 0 would leave a host that really reads the other one without de-clicking at a version switch.

`content` is used instead of `generation`: the token has exactly one use, to let `apply_output_declick` decide
whether this block and the previous one are the same output. `generation` answers "how many times was it
published", so re-synthesizing the same material (curves unchanged, only the version number moved) would change
the token and arm a 64-frame seam, measured once every 0.68 s, exactly the periodic click the user heard. `kind`
(Raw / Processed / Passthrough) is kept: it answers "what content is this side" and is orthogonal to the content
fingerprint; both must take part, or a real source switch and a re-synthesis would be judged the wrong way round.

## `record_click_sample`

Why `max_step`: a click is, in the waveform, one large jump between adjacent samples. Peak, RMS and zero-crossing
rate cannot see it: a 20 ms piece of music can keep the same peak and jump in the middle. The adjacent difference
is the only reading that corresponds directly to what is heard.

The ledger switch (`click_audit_enabled`) must be switchable off: `record_click_sample` scans the whole output
buffer on every block (two channels x block length) and keeps writing `[click]` lines. The field log had
`[click]` at 9801 of 26617 lines; a diagnostic tool so expensive that it changes the behavior being observed is no
longer a diagnostic. It shares the policy reading with the output fill audit and defaults to off.

A coverage edge is also a seam: when there is no source switch but there is a flip point between the host's dry
sound and the processed result inside the block, that is an audible signal change too. Marking it in the ledger
lets "false holes" like round 23 be found without the user's description. The position this block read has
already been recorded by the snapshot publisher (the first relaxed store of `copy_block_at`); the ledger carries
it per block, so "which project second is this silence at" does not need to be inferred from the block index,
which equals time only when blocks are strictly contiguous (`RecordedBlock::jump` answers that).

## `warm_audio_caches`

It is public because both formats must call it (VST3 at component construction, CLAP in `create_plugin`). The
one that does not call it does one `std::env::var` (allocating a String) in the first audio block, the only heap
allocation on the realtime thread. The buffer-audit switch is likewise read only once on the audio thread, and
without warming it that is one heap allocation in the first block.

## `log_click_report`

It is driven by a non-realtime timer because that is the only periodic point that exists reliably and is not on
the audio thread; the audio thread only records. The report itself is "scan 256 atomics + format", the same order
as a UI refresh.

Why not WARN per entry anymore: in a 30 second render in the field there were 182 `envelope` and 30 `step`
entries, all of them coming from normal musical dynamics (see `click::blames_us`). Printed per entry as WARN, the
WARN channel stops being "something worth a look" and becomes "all output": the user can only see the useful lines
by filtering, and a diagnostic tool at that point is no longer a diagnostic. There are now two exits:

- with evidence (a frame in this block is not ours): WARN, merged per class into one line within 1 s;
- readings only (the content is moving by itself): DEBUG, merged into one line within 5 s.

Both exits keep the full reading (including position) of the strongest entry, so merging loses no localization.
The evidence is rate limited too: a systematic coverage defect makes every block carry uncovered frames, and
printing each would flood the log; the limiter line carries "how many were suppressed", so "this is systematic"
stays visible.

## `log_snapshot_readout`

Why this line must exist: "intermittent silent gaps during playback" has two completely different causes that
were indistinguishable in field logs before:

- the render content itself has a hole: exports are equally affected and the problem is in the synthesis;
- playback cannot read content: `copy_block_at` returns `0.0` per sample outside the snapshot range, the problem is
  "this block has no content" and not "the content is wrong".

The kernel side excluded the first with a per-frame comparison (the longest continuous silence of the reverse /
loop / reverse+loop renders was 1 frame). The second had no reading at all: `SnapshotPublisher::misses` only grew
and was never read, and `bound_snapshot_fallback` no longer has a reader. Printing both numbers together lets the
next report answer directly "was this silence that we had no content, or that the content itself is silent".

The gate count is carried because the first two readings only answer "was there content when reading the
snapshot"; the path where a whole block is filled with zeros by `apply_gate_fade_out` does not read the snapshot
at all and so does not exist in the first two readings, which is how the "I hear silence and the readings are
zero" stalemate in the field came about. Putting it on the same line makes three things separable at once: we have
no content, we closed the gate ourselves, or downstream dropped frames. Only the Rolling tier is reported: the
fade-out when stopped is correct and grows every block; only "the position is moving and the gate is closed" is
evidence of a defect (that block would be really played out). Once the structure is in place it should stay 0.

A past-end read is only a defect while the position is moving: when stopped or with the cursor pinned at the end
of the package the host still processes at a fixed position and reading past the end is inevitable, and counting it
would print a line forever for "parked at the end of the material", a reading nobody ever needs to look at. Same
criterion as `gate_cleared_rolling`: report only the half "the position moves and the content is gone".

The key is the shape (edge trigger), not the counts: all four counts only grow, so using them as the key changes it
every block, no different from printing one line per block (it was 10162 of 26617 lines in the field log). The
edge that carries information is "this kind of problem appeared", so the key is four booleans, and the counts stay
in the line as "accumulated since the session began".

## `transport_is_rolling`

Callers are on non-realtime threads (session actor / UI timer), and the host play flag can only be delivered by the
audio thread. `last_playing` is exactly the reading every realtime block writes (one relaxed store per block in
`playback.rs`): reading it needs no lock and does not wait across threads for the host. "The latest block" is
enough because the reading only decides whether a past-end read counts as a defect; getting one block wrong changes
no behavior, only whether a log line prints.

## `log_capture_context`

The hard fact when investigating "start window / pinned position" is what the host actually delivered: which bit
of `state`, whether `projectTimeSamples` moves, whether `continousTimeSamples` has a value, whether
`projectTimeMusic` has a value. None of these fields used to be printed, so every round had to guess the shape
from "the user listens once more". It reads the ring record instead of a new set of atomics: the ring already
records all fields per block (the audio thread only writes atomics, no allocation), and reusing it avoids a second
reading that drifts.

The dedup key excludes the position (see `BlockTraceRing::last_context`): deduplicating by the whole line equals one
line per block (the position keeps moving, so the whole line always differs). The position is covered by one summary
line per `CONTEXT_SUMMARY_MS`, and only a really changed shape deserves a line of its own. It is DEBUG because the line
answers "what shape did the host give now" rather than "what went wrong"; log levels are split on exactly that
(log_policy: High = per-callback / per-block diagnostics). It used to be WARN: in a 30 second render it was 91 lines and
the WARN channel was full of readings. Shapes such as a pinned position or a frozen music field will certainly be seen by
those who chose High.

## `report_capture_passes`

It had to move out: that line used to be a `log::debug!` inside `process`, taking the global log mutex, and the `speed`
part also `format!`-allocated, all on the realtime thread; an unpredictable block is a glitch / dropped frame, and it
describes mostly normal pass changes. It is summarized every 30 s because in a 10 minute session printing every pass is
hundreds of lines, while "how many passes, why the last one" can be read from the summary in a second. `speed=` (is this
pass a render or live monitoring, direct evidence) and `fed=` (total fed frames) used to appear only on the audio-thread
line; after that line moved away someone must keep reporting them, or the basis for reading that stretch disappears.

## `log_capture_report`

Before this round, hunting a click depended on "the user listening once more": the plug-in had no readings for "this
block switched source" or "this block's position went back", so the same symptom was repeatedly attributed to different
mechanisms. The two lines turn it into decidable numbers: `[capture] pass` (how many times the content source switched
in one playback, I-2, ideally 0) and `[capture] clock` (whether the position continues block by block, I-3, `rewinds`
ideally 0). They are deduplicated because the 20 ms UI timer drives them (50 lines per second otherwise): the criterion
is "did the content change", with all counts in the fingerprint.

The preview pass phase / origin / cursor are real-machine diagnostics answering "did it confirm, where did it start and
where is it"; without this line a 1 s truncation could only rely on the user's retelling. The pass line is DEBUG because
`switches` looks like a fault counter but is not: a normal render always has a value, every pass's first block switches
from the previous pass's source to this pass's source (11 times in 30 seconds in the field, all on pass boundaries). The
real fault counters are in `[capture] clock` (position regression) and `[click]` (uncovered frames).

It iterates over streams instead of picking one index: the old code indexed `streams[]` with
`snapshot_index_for_rate(project rate)`, which is the index of a snapshot publisher (0/1) and not of a process stream
(0=realtime/1=prefetch/2=offline). A 48 kHz project therefore always read prefetch while the realtime stream never had a
block recorded, so this line was never printed in the field log.

## `log_clock_line`

How to read the line: in steady state `delta_min == delta_max == block length` and `rewinds == 0`; any other shape means
position accounting missed an item, and that is the click. `counted=` is the number of blocks whose position was advanced
by the counter and `jumps=` the number of times the host-reported position differed from the counter. Both large with
`rewinds` at 0 is healthy: the host really pinned the position and we caught up each time it resumed reporting.
`ui_offset=` / `lead=` / `window=` are UI playhead domain readings: offset is the difference between the current feed
position and the cursor; lead is the host render lead measured when playback stopped (`none` = the session never stopped
playback, rising falls back to the middle of the warm-up window); window is the latest warm-up window width.

`pass_rewinds` must sit beside `rewinds`: `rewinds` does not count pass boundaries, so "re-anchoring every 1.024 s" was
completely invisible in the old reading (passes went 20 -> 51 in the field while rewinds=1).

Readings and events are separate: the line is a periodic reading that changes whenever `jumps` changes, and `jumps` keeps
moving in a normal session (the host counts once every time it resumes reporting position), so it could print every 100 ms
and take 110 lines in a 30 second render, all of them WARN. The one thing it really wants to alarm is a position
regression (`rewinds` / `pass_rewinds` growing): that is the signature of "content replayed once more", which the user
hears as a click. So the reading drops to DEBUG (High tier) and a separate WARN event is emitted when regressions grow,
one per occurrence with the before/after readings.
