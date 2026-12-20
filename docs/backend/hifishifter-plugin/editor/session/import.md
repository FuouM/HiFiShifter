# import.rs

Source: `backend/hifishifter-plugin/src/editor/session/import.rs`

Load / import-domain commands of `EditorSession`: document assembly (`ensure_loaded`), Capture
timeline loading, source path materialization, ID rewriting, host fact projection and import-ready
announcements. Loading is the one-way accumulation path "host model -> `TimelineState`" (criteria
in `docs/host-extension-boundary.md`). The methods were moved mechanically from the giant `impl`
block of `session.rs`; session semantics are unchanged.

## `ASSEMBLY_PENDING_BUDGET_MS`

3 s: a normal round of assembly finishes within 20-120 ms (see the existing trade-off in
`should_defer_assembly`), while the field shape "never converges" is measured in **tens of
seconds**. 3 s covers one normal deferred assembly and still surfaces the reading while the user
is looking at the line.

## `session_now_ms`

A wall clock is fine because it only answers "has this wait exceeded the budget", and the
consequence of exceeding is "keep the old key and log a warn": a clock jump at worst ends one wait
early or late and never changes data. A process-monotonic clock is not usable here: it starts at 0,
so "how long" would read 0 in the first three seconds after process start and the boundary
condition could not even be reached (not even constructed in a test).

## `EditorSession::install_document_params`

- **Why map instead of replacing the whole table.** The document's root keys are `track`, this
  session's `{namespace}track` (see `rewrite_ids`). Direct assignment would make roots vanish: the
  analysis round would not find them, `pitch_orig_key` would stay `None`, and the UI would stay on
  "analyzing".
- **Why a per-root patch.** The composed view only contains roots that are computable this round
  (roots without a baseline are skipped); replacing the table would delete absent roots outright
  and their parameter line would vanish ("after switching screens one line is missing").
- **I6: the key must equal the one computed on this projection.** A key is a function of the
  projection of the timeline, not a property of the curve. The document side computes keys on
  **another projection** (it once had a few clips fewer: items that could not be claimed by a
  region were not in `clip_ids`). Writing keys of two projections into one slot in turn was the
  field loop of 4.5 INVALIDATE per second and 300 `[pitch:trim]` lines per second. There is now a
  single projection (`pitch_source_projection`) so the two keys are structurally equal, and the
  code still checks each time: equal keeps, unequal drops and leaves one log line. "The two
  projections diverged again" therefore changes from "silent re-assembly every round" to "one log
  line plus a closed gate waiting for one assembly", and the next regression of this kind is
  identified at the first report.
- **Why it cannot be cleared unconditionally.** The semantics of `pitch_orig_key` is "which
  original line has **already been assembled**". Clearing unconditionally keeps the render gate
  closed between two parameter fetches; writing unconditionally from this projection would let
  "never assembled" be called "assembled" (`pitch_orig` still all zero while the key says latest),
  and rendering would start with an empty original line.
- **No local layout key.** It was once stamped into `entry.pitch_layout_key`, but that curve was
  assembled for the **document side's** layout, so the assembler believed "already latest" and
  never re-assembled after a move / stretch. The layout key has one source: the assembler.
- **Content equal is not layout equal.** The content key deliberately excludes the project position
  (moves / stretches do not change it), so this branch hits after **every geometry change**. A
  previous round replaced `pitch_layout_key` here with "the layout computed from this projection";
  the curve was still old but the key said new, so `build_pitch_job` decided "already latest" and
  the only re-assembly path was short-circuited forever. Nothing is changed here now: the layout key
  is written by the assembler, which will find the layout mismatch itself and re-assemble.
- **Two mismatches must be told apart** (see `TrackParamsState::pitch_projection_fingerprint`):
  the same projection with different content/geometry truly needs re-assembly (drop the key);
  different clip sets mean this round's keys are not comparable. Dropping the key would record
  "not aligned yet" as "needs re-assembly", and the re-assembly waits for an input that never
  arrives, so the UI draws the original line as "unassembled" (semi-transparent) and the user sees
  "the original line does not update after moving a clip". No fingerprint (old payloads) is treated
  as "same projection" to keep existing behaviour (drop the key, wait for one assembly) instead of
  guessing "diverged".
- **Same projection, different content key: record "waiting for an assembly" but keep the key.**
  The old code cleared both keys to express "needs re-assembly". That gave one field two meanings
  with opposite consumers: `get_param_frames` reads it as "no original line" (returns empty
  `orig`), the render gate reads it as "must wait for analysis" (the track is silent). Now "waiting"
  is expressed separately by `pitch_orig_pending_since_ms`; the key stays, so the line is old but
  visible and renderable, consistent with the over-budget branch, while the wait start is still
  recorded (otherwise "how long have we waited" could not be answered).
- **Do not drop the key** (see `RootBaseline` / I6): `pitch_orig_key == None` should only mean "this
  root really has no original-line data". Using it for "needs re-assembly" costs twice:
  `get_param_frames` returns an empty `orig` and the frontend keeps its old array for an empty
  same-window response, so the UI and backend disagree on "which line it is" (S1 + S2); the render
  gate (`root_pitch_assembly_pending`) uses "key empty" as the criterion, so the track is silent
  until assembly finishes. Keeping the old key gives "line is old, but visible and renderable".
  Re-assembly is not skipped: `build_pitch_job` compares the content key **computed from this
  projection** with the old key in the entry and queues an assembly when they differ, regardless of
  whether the key is empty.
- **Projection diverged: write no key at all** (see `pitch_ledger`): a curve and "which layout it
  belongs to" are an inseparable pair. A previous round wrote `pitch_orig_key = Some(local_content)`
  without a matching curve, which is worse than dropping the key: dropping at least triggers an
  assembly, while "key present, curve absent" leaves the root on "assembled" forever and the UI
  draws the previous layout's line. Now the **document side's** key and curve (assembled together)
  are kept and one log line is written; when the projections align, the next round converges.

## `EditorSession::ensure_loaded`

- **A generation that is not applied is not a host conflict.** `workspace_snapshot` overlays local
  curves on the latest host geometry; reload is only deferred while ARA has not re-delivered input.
- **Why "not ready within a session" is not a conflict.** `ready` means "has ARA re-delivered
  usable input" and is reset to `false` by **real content changes** within the session (geometry,
  region added/removed, source content). The host has merely not sent `endEditing` yet: a
  convergent **deferral**, not a conflict the user must resolve. Earlier both shared one `ready`,
  so every edit hit a string of "not applied yet: Conflict: host changed" (self-inflicted: the
  plugin's own write-back triggered it). Now the existing timeline is kept in-session and waits
  for `endEditing` to converge; only "not in a session and no input" is a real host conflict. If
  never loaded it must still continue, or the UI stays blank forever.
- **Why not always return Conflict.** After changing content the host may send neither
  `endEditing` nor `notifyModelUpdates` (background restore, mid project load). That is not a
  user-resolvable conflict: reporting it freezes the window on an old reading and every later
  operation repeats the same error. As long as we **did observe** the content change
  (`last_content_change` is recorded), keep refreshing the UI from the last published timeline
  (local curves still overlaid) until the host settles and `remap_and_log` naturally overrides it.
  `ready == false` without any observation is a real conflict: the host says input is unavailable
  and we have no attributable change; report it, do not be silent.
- **T2: ask where the input is stuck before deciding on a conflict.** `ready == false` has three
  very different causes that used to share one Conflict: the host temporarily took back sample
  access / has not read PCM yet (`AwaitingSamples`), not a conflict, wait a tick; the host has not
  delivered any audio source yet (`AwaitingRegions`), likewise; authorization present but unreadable
  (`Degraded`), a real fault, but **actionable** and to be classified by `host_audio`, not by
  "host changed". Only "no reading and no observation record" keeps the original Conflict.
- **Reversed clips are not a whole-session failure, and not isolated anymore.** Reversal is existing
  **host** state (REAPER `SOURCE SECTION MODE` / negative `PLAYRATE`) and the user did nothing wrong;
  an `any(reversed)` once returned `Err` here, escalating "one reversed clip" to "the whole plugin
  will not open". Isolation (`ReversePolicy::Isolate`) only solved "do not kill the session" at the
  cost of never rendering reversed clips. F-4 established that ARA reports **mirrored coordinates**;
  the seeding layer (`project_host_take_facts_locked`) flips the window back forward and the kernel
  reverse math takes the window backwards, so these clips are now materialized as usual
  (`Materialize`) and really render. Forward rates go to the kernel pitch-keeping path and no
  longer keep all stretches out of the GUI.
- **Revoke "gave up waiting" at load.** This moment is the only semantic point for "re-analyze for
  new material": a stuck-analysis verdict from the previous material must not follow the new one,
  or newly recorded material would be treated as "cannot compute" and rendered degraded (see the
  `analysis_abandoned` field).
- **T1: `pitch_orig_key` is no longer cleared here.** The old code cleared display-layer keys per
  root at load; that was the start of R1. Invalidation now belongs to the baseline layer:
  `RootBaseline::pitch_key` shares its source with `build_root_pitch_key`, which the analysis
  pipeline recomputes at every assembly. (Invalidation for the same source with swapped PCM is not
  wired yet; see Plan 9.2.)
- **Must be paired:** the inventory holds host **mirrored** coordinates and `project_host_facts`
  flips reversed windows back forward; without it the reversed window in the UI disagrees with the
  real sound.
- **Do not declare "audio applied" here.** `applied` means "this generation's **audio** has been
  published", while this function only loaded edit/timeline state. The old code wrote
  `applied = generation` here, so any reload (host write-back, focus change, model callback)
  recorded "audio not yet re-rendered" as applied, the automatic-render wait loop was released
  early and the user heard the previous version. The real writer is the render completion branch
  (the Ok branch of `complete_render`).
- **Only request synthesis / notify when the GUI would see a difference** (see
  `notified_fingerprint`). Both used to be unconditional: a reload where "the version moved but the
  content did not" both queued a synthesis (`render_requested` -> status bar `rendering=1` forever
  -> "loading" forever) and made the frontend re-fetch the whole graph, while the reload itself may
  have been triggered by that re-fetch: the loop closes.
- Push curves on any geometry/content change (`emit_clip_pitch_data_if_changed`): the frontend
  reference line is "pushed", not "fetched"; a fetch only fills curves that never existed.

## `EditorSession::load_capture_timeline`

- **Why geometry is rebuilt every time.** The capture store has one version quantity, the "active
  take", without the multi-level generations of ARA. The rebuild cost is flattened by the
  content-addressing of `materialize` (the same PCM reuses the existing analysis copy, see
  `host_pcm::matches_authorized_pcm`), and the gain is that after "recording ends / take switch /
  clear" the UI necessarily follows, with no extra invalidation channel to maintain.
- **Why parameters are kept.** `params_by_root_track` holds the user's edits in this session, and
  the timeline from the capture store has geometry only: replacing it would wipe curves (the
  invisible "edited pitch, recorded again and it is gone" bug). The track identity (`capture-track`)
  is stable across takes, so keeping by key is safe.
- **Version = material generation, not the take number.** The projection spans all takes (the later
  recording wins) and deleting an earlier take also changes the timeline while the take number does
  not.
- **Why the restore payload merges into `kept`.** It must go through the same normalization
  (`ensure_params_for_root`) as the curves edited in this session; a direct insert would bypass it
  and, when the curve length does not match the project, the UI would draw beyond the end. The
  archive arrives only when the project opens, when `kept` is empty, so letting `kept` override it
  is safe: if both truly exist, the user's current edits are more authoritative.
- **Why the namespace is bound here.** Keys in the payload are stable (without `hfs-ui-...-`) while
  `rewrite_ids` below rewrites the projection into the **current session's** namespace; without the
  binding `kept.get(root)` always misses, which is exactly why "all parameters were lost after
  reopening the project".
- **Non-ARA: host MIDI is part of the timeline.** A plain insert has no ARA region so the audio
  projection has no MIDI item. A workspace refresh failure only logs: Capture audio stays usable
  and "the host has no MIDI" must not fail the whole timeline.
- **Content identity follows the PCM.** The Capture analysis cache key reads `content_id` first;
  the content-hash fingerprint is written again so that "same take number, different content"
  always misses and "same content, another take" always hits. ARA fingerprints are handled by
  `refresh_source_fingerprints`; this only serves Capture. The generation goes into the registry,
  not into the clip (`pitch_analysis::cache::content_generation`): the generation is a property of the
  **content**, written once and read from one copy by every view, whereas writing it into the clip
  would require each view to copy it and views diverge.
- Only curves of roots still on the current timeline are carried over (deleted ones leave no
  residue). The normalization step always runs: it fits curves to the target frame count of the
  current project length and drops original-line caches that do not match the new source (keeping
  what the user explicitly edited). Other user content (scale / Tempo Map / private groups / track
  settings) is overlaid once, because the projection has no source for it.
- **Invalidation authority.** A new take with different source content must invalidate cached
  original line / dynamics spectra. The **only authority** is the expected-key comparison in
  `ensure_params_for_root`: roots whose key matches (material and layout unchanged) keep it and
  mismatching ones (take swapped / source window moved) are cleared. An unconditional clear after
  it destroyed the keys it had just preserved, so every forced reload (the VEGAS family calls
  setState -> `request_reload` on every setActive) made the render version obsolete by itself: the
  key clears, the fingerprint must change, `timeline_revision` must advance, the version gate always
  says "stale", and every reload queues a real render with bit-identical output (VEGAS, 23:43:56 to
  23:44:30: 15 mixdowns in 30 s, the status bar "rendering" flashed on every playback). Revoking
  "gave up waiting" stays: new material gets another chance; with unchanged material it clears an
  empty set with no side effect.
- Host musical readings are read-only host authority: Capture has no document and reads the owner's
  own clock.
- **Carry the track's own settings.** The projection rebuilds tracks every time, so "the user turned
  off synthesis / switched the analysis algorithm on the track header" would be silently reset after
  the next recording or take deletion (both trigger a reload). Track-level settings are of the same
  nature as selection: **user choices**, not "geometry of the material". They are carried only when
  a track of the same name existed, so "first creation" still gets the projection defaults
  (synthesis on, see `capture/timeline.rs`).
- Capture has no host atlas and hence no "edit baseline" (commits do not go through the accept gate).

## `EditorSession::check_source`

Three answers because the function used to squash two completely different situations into one
`Err`: **not yet authorized** (the source we just imported while the host has not created its
region; a **transient** state that heals itself in a second) and **denied** (the path is unrelated to
any host item of this session: a security boundary). With one `Err` the frontend could only record
both as a permanent failure (`failedLevels`), turning "not its turn yet" into "no waveform until
reload"; the user's words were "it recovered only after reloading". The protocol already
distinguished them (empty payload = not ready, the frontend has a 3 s cooldown plus bounded
retry); the backend merely did not use it correctly.

Why this is not a relaxation of the security boundary: it only accepts "paths we just wrote for a
host item", and that record is written by the import command **after the host item was built**; the
evidence comes from the host, not from the caller. The log line is plain info without a rate limit
because the gate (`check-log-levels.py`) says "Info is narrative, no limiting", and there is only
one line per request, only within the few hundred milliseconds in which a pending import is alive;
it should be seen rather than folded into a `[throttled]` summary.

## `EditorSession::project_host_facts`

Why this must be a separate step after `present_host_inventory`: the latter writes the **raw** host
`D_STARTOFFS` (mirrored coordinates when reversed), while `project_host_take_facts_locked` is the
**only** mirror-restoration point in the repo. The editor path used to do only the former and
miss the latter, so the reversed window in the UI was mirrored while the sound was right (the render
path restores): the user saw "reverse Offset logic is wrong". Why not add one call inside
`present_host_inventory`: that function is used by other call sites (incremental refresh etc.),
and welding the two duties together would make callers that only want an inventory refresh trigger
a fact projection unexpectedly. Naming them separately and calling the pair explicitly keeps the
boundary clear.

## `EditorSession::published_fingerprint`

Why the two atomics are mixed in: the `get_timeline_state` payload also has decorations derived
from the host geometry generation and the audio generation (`host_media`, `host_fades`). When they
change the timeline itself may not change a byte while the UI must refresh; comparing only the
timeline would swallow such updates.

## `EditorSession::announce_import_ready`

A separate event because `plugin_host_changed` only says "the timeline changed"; the frontend
cannot distinguish "this publish is the host finally claiming that import" from "something else
changed". The things to do after an import (clear the pending state, run one normalization, replace
the hatched placeholder with a real clip) all hang on this one promotion. `trackId` is only a
diagnostic hint: the landing comes from the inventory of the import round and the host may have
moved it since; the frontend locates by clipId, not by that edge.

## `EditorSession::report_stalled_imports`

Why the timer asks and not the publish path: if the host never publishes, the publish path never
runs, which is exactly the case in which the user has to be told. The timer is the only observation
point independent of the host's rhythm.

## `EditorSession::pending_report_due` / `pending_report_stage` / `note_pending_components`

`pending` is the OR of six components while the frontend only sees one line, "Applying
automatically...": users cannot tell "running normally" from "stuck", and neither can we; no log line
said which component held the state. Three tiers: 3 s answers "what is this round doing", 10 s
answers "which component holds it", 60 s answers "it has not finished and shows no sign of
converging". Each tier is one sentence, so the log reader does not need to infer phases from
timestamps. "Computing" and "stuck" must be separable: `blocked=analysis` only says "waiting for
analysis", not whether analysis is still progressing or stopped long ago. `assembly_pending` is the
number of roots waiting for re-assembly (converges to 0), `queued_updates` the analysis receipts not
yet consumed. Third divider: the batch progress itself. The two numbers say how many receipts remain
unconsumed, but the most common `blocked=analysis` case in the field is **the analysis thread is
computing** (one 66k-frame clip takes seconds); then both numbers are 0 and read identically to "it
stopped long ago". Reporting the batch progress as is (`3/52`) resolves it: moving is normal, stuck
at the same number is stuck.
