# channel_scan.rs

Source: `backend/src-tauri/src/commands/channel_scan.rs`

A **resumable scan** that folds fake-stereo takes (L == R) to mono: one implementation, two
triggers (background scan after project open, and explicit user commands).

## Why the scan must be resumable

The old implementation made the v4 to v5 fold a one-shot synchronous migration inside
`open_project`, keyed on the project version. It had two fatal properties:

- **One shot**: a take that was not decided at open time stayed at `channel_mode = 0`; once the
  project was saved as v5 there was no second chance, and 0 is respected forever as an explicit
  user decision.
- **Fully blocking**: it decoded every stereo source on the command thread, which froze the UI
  for minutes on large projects. The slower it ran, the more likely a file was temporarily
  unreadable, so the miss rate rose too.

The decision is now idempotent: the verdict, with its context (content fingerprint, policy
signature, consumed range), is stored in
[`hifishifter_kernel::channel_decision::ChannelDecisionRecord`]. Only takes whose record is
missing or not authoritative become candidates. Unreadable files are recorded as `Pending` and
**retried automatically on the next open**.

## Three phases (aligned with the lock discipline)

1. `collect_targets` (lock held, zero I/O): snapshot the minimal fields of candidate takes.
2. `plan` (**outside the lock**, decodes): decide per source file group, producing outcomes.
3. `apply_planned` (lock held, zero I/O): write back by id and invalidate affected caches.

The background trigger is `request_channel_scan`: it runs once after a project opens and only
then requests background pre-render. The order matters: otherwise freshly rendered results would
all be invalidated by the following fold.

## Scan generation and re-run flag

The generation counter lets in-flight scans discard their results after a project switch;
without it the previous project's scan thread would write conclusions into same-id takes of
the newly loaded project (reusing clip/take ids across project files is normal).

A request arriving while a scan runs must not be dropped: the running scan may already have
taken its snapshot, and media imported or relinked afterwards would not be in its candidates.
Dropping the request would defer those takes to the next project open, contradicting the
"resumable" promise.

## `ScanEligibility`

"0 takes" must be explainable, otherwise the command is a black box when something goes wrong:
a selection that does not match the backend, selected clips that really have no audio source,
and everything being user-sealed all look identical in the UI (0). `total_clips` (not affected by
the selection filter) distinguishes an empty project from a selection that does not match it;
looking only at "0 hits" would misreport one as the other.

## `take_audio_source`

The take's audio source path is the same data the **render path** reads.

Engine, pitch editing and mixing always read `Clip.source_path` (the same-named projection of
the active take, maintained by [`crate::state::ClipTake::apply_to_clip`]), whereas the scan used
to read only the take's own fields. When the two drift apart (old serialization, archived
snapshots, derived paths) the worst inconsistency appears: **the user hears audio but the scan
thinks the take has no source**, so "scan fake stereo and convert" silently does nothing and the
status bar shows 0 takes forever.

Resolution therefore follows render semantics: the take's own path first; when missing, **only
the active take** falls back to the clip projection (the projection is its path). An inactive take
must not fall back: the projection belongs to the active take, and borrowing it would conflate two
different materials.

## `collect_targets`

`only_clip_ids = Some` collects only those clips (manual selection), `None` the whole project.
`include_settled = true` also collects already-decided takes (manual re-scan: the user explicitly
asks for a re-decision); otherwise only candidates approved by
`channel_decision::needs_auto_scan` (background scan: only fill in missing verdicts).

`respect_user_seal` decides whether **the user's channel-mode choice can veto the scan**:

- `true` (automatic scan): takes with a trusted seal are always skipped; a background flow must
  never silently overturn a user choice.
- `false` (explicit command): the seal does not veto, but is recorded as
  `ScanEligibility::overrode_user_seal` so it can be reported honestly. The user just clicked
  "scan fake stereo and convert", which is a newer and more specific instruction than an old
  setting (and folding only happens when L is approximately R, and can be undone in one step).

When `takes` is empty, the projection itself is the only take; this matches the materialization
rule of `sync_take_from_flat` field by field. It must not be treated as "no audio": the render
path still plays the projection's path, and skipping it would bring back "audible but not
scannable".

## `plan`

Grouping by source file (`scan_sources_grouped`) is used because the same audio being referenced
by several takes is normal; decode cost then scales with the number of files, not references. With
`want_details`, true-stereo takes get one extra evidence query (out-of-tolerance sample ratio /
max difference). That query always hits the decision cache (the grouped scan just wrote it), so it
causes no extra decode; the background scan does not need evidence and passes `false` to avoid
pointless cache lookups.

## `apply_planned`

If `expected_generation` is not `None`, the generation is validated first and a mismatch abandons
the whole batch (an in-flight background scan noticing that the project switched); `None` is
returned when the generation check stops it.

`with_undo` decides whether an undo step is left: manual commands do (the user can undo),
background migration does not (it is part of loading, not a user edit). The undo step is created
**lazily**, right before the first real mode write, so an all-no-op batch leaves no empty step.
The undo decision first checks whether the batch has any **audible change**: the decision record
is internal bookkeeping, and its first appearance is not a user edit; leaving an undo step for it
would make the user press undo and see "nothing changed". The same holds when the verdict says
"fold" but the take is already in the target mode.

If a candidate came from "projection is the only take" (empty `takes`), it is materialized with
the same rule before write-back; otherwise the by-id lookup misses and the fold is silently
dropped, which was another cause of "0 folded in the report".

Channel mode is an in-memory projection of the active take: after editing the take it must be
materialized back to the projection, or the next sync overwrites it with the stale projection
(the frontend reads the projection as well). When only bookkeeping changed, the engine must still
see the new timeline (records ride in the snapshot), but no render cache needs invalidation since
the sound did not change.

## `request_channel_scan`

Background pre-render is requested only after the scan completes, since folding invalidates render
caches and doing it the other way round wastes all earlier renders. With no candidates, rendering
is released at once. If a round is already running it may have taken its snapshot already (an
import or relink happened after collection), so a "run again" flag is set for the running round to
take over. Pre-render is released regardless of the scan result, or one failure would stall
rendering forever. On error the round does not spin-retry (a persistent fault would become a busy
loop).

## `run_scan_pass`

Decisions are made in batches, each written back and reported immediately. Doing the whole set in
one go would leave large projects with no feedback during the scan, and batching also detects a
mid-scan project switch earlier.
