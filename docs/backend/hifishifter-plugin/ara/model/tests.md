# model/tests.rs

Source: `backend/hifishifter-plugin/src/ara/model/tests.rs`

Rationale of the model regression tests.

## `creating_a_playback_region_advances_the_render_version`

A P0 regression. A split in ARA is `destroy(parent) + create(left) + create(right)`.
`destroy_playback_region` invalidates, but at a moment when the two new regions do not exist yet; if
`create` did not invalidate, the five components of `PreparedVersion` (model / edit / epoch / scope /
keys) could all be equal, `prepare_job` would return early, and sound and UI would stay on the old
version forever (the user sees "nothing happens after a split" in Cubase). It asserts two atomics:
`revision` (the model generation, also the early-exit criterion of `refresh_host_geometry`, which decides
whether a new region gets the host item GUID) and `render_epoch` (the snapshot generation).

Contract asserted: the callbacks only register; the close invalidates once (see
`DocumentSession::note_content_invalidation`). It runs on the host main thread, and invalidating globally
in every callback would make any in-flight host enumeration abort and back off: a 52-item paste is 52
times that, and the user sees "the host hangs for a long time".

## `a_slot_sync_matches_a_full_rebuild`

The three ARA region callbacks were changed from a full rebuild to
`ModelHandle::sync_session_derived_slot`: one paste of 52 items is 52 callbacks, and a full rebuild over
104 regions is 52 times "clear the table and deep-copy each", all on the thread pumping host messages.
The incremental path is right, but "right" must be proven: the two paths write the same table, and any
divergence (missing the removal of a destroyed slot, reverting a published `ara-item-{guid}` form to
`ara-region-`) makes the UI create a track from a stale id ("an extra track after a split").

`canonical` compares `Debug` output: `AraPlaybackRegion` has only scalars and `String`, so a whole
`Debug` comparison equals a field-by-field one and cannot silently miss a future new field.

## `model_with_one_region`

It goes through the real create callback and not a direct edit of `document`: editing directly bypasses
the identity registration of `allocate_region`, the version advance of `clear_renderers()` and the
derived-table sync of `sync_session_derived_tables`, which are exactly the three things pinned here. The
existing `a_host_split_*` tests used that bypass and so could not find "the remap ran 4 times".

## `a_deferred_edit_close_still_publishes_the_timeline`

Regression of issue 2c: `endEditing` is deferred while a content reader is alive (see the bridge's
`pending_end_editing`) and it is the only place calling `remap_and_log()`. The host does not resend
`endEditing` for the same edit session, so after the deferral the three re-run points
`destroy_content_reader`, `enable_audio_source_samples_access` and `notify_model_updates` must close
again. If any is not wired, `remap_and_log` never runs, `document.timeline` stays `None`, `claimed_items`
stays 0 and the UI sits at "waiting for host audio". It is tested at the model level because the re-run
points are in the bridge layer but the invariant they protect is the model's: "one close, one publish".
The bridge-side calls are covered by the logs of `ara_entry` / the controller and the T4 reopen test.

## `end_editing_skips_the_remap_when_the_model_did_not_change`

Measured with Cubase 15, one split computed the same model 4 times (log 22:20:54: the mapping reading of
the same `playback_region #0` appeared 4 times in a row). Every recompute reruns the parameter projection
and the host inventory refresh and may invalidate render inputs; that is the direct source of the
automatic-apply "freeze, then publish" window being interrupted by itself and reporting
`Conflict: host model changed during automatic apply`.

## `a_stuck_rebind_request_skips_projection_and_says_so`

"Projection skipped" and "the whole close failed" are two entirely different failures for the user: the
former "the UI reacts but the curve does not move", the latter "nothing syncs". The log line
`ara.rebind.stuck` is the only distinguishing point and is emitted only when `needs_rebind` blocks the
projection. The test does not assert log content because the test bed does not capture logs; it asserts
observable state (the timeline published, the new geometry took effect, `params` not written), and the
existence of the log is guaranteed by its limiter key.

## `a_burst_of_end_editing_collapses_into_one_trailing_publish`

WP-35. A REAPER batch paste or delete sends one `beginEditing` ... `endEditing` per item. Each close is a
non-preemptible full remap (measured 17 ms); 52 items are 0.9 s of host main-thread occupation, a direct
component of "the host hangs after pasting". The merge window turns "the first immediately plus the rest
trailing once within 33 ms" into an assertable rule.

## `the_idempotence_gate_skips_the_remap_but_still_prepares_renderers`

A5. Cubase sends the same model 4 times for one split, and `remap_is_redundant` rightly skips the
recompute of the last 3 (no repeated projection, no repeated invalidation of render inputs). But if the
skip also skipped `prepare_renderers()`, the only path that sets `ready` true would break: a false
`ready` makes `ensure_loaded` return `Conflict: host changed`, which the user sees as "the host edited but
the plugin is out of sync". This test turns "idempotence applies only to the recompute" into an
observable fact: 4 closes, `remap_stamp` changes once, `ready` is always refreshed.

Why it does not hold the transaction like `host_audio_state_tests`: `prepare_renderers` takes the
document transaction itself (`render/document.rs:1283`); calling `remap_and_log` while holding it would
self-lock on the spot. That test holds the lock and calls `invalidate_render_input`, which deliberately
does not take the transaction. Here the assertions run without the lock, waiting only when a background
task may remain.

## `the_remap_fingerprint_covers_regions_without_an_allocated_key`

`remap_fingerprint` once started with the region key and filtered with `?`, while direct construction of
`playback_regions` (restore path, fixtures) does not go through `allocate_region` and `region_keys` is
empty. Those rows were dropped entirely, the fingerprint degraded to "empty == empty", so real changes
were treated as no change and the remap was skipped (`persisted_b_edits_follow_host_identity_...` failed
because of it). An idempotence criterion that can miss inputs is more dangerous than no deduplication.

## `a_host_split_keeps_both_halves_and_remaps_once`

The most important test gap of its round. The earlier split tests (`a_host_split_registers_...`) built
`lineage_frame` by hand, edited `document.playback_regions` directly and called
`register_host_split_lineage()` directly, bypassing the three callbacks themselves, hence the version
advance of every `clear_renderers()`, the identity registration of `allocate_region` and the
derived-table sync of `sync_session_derived_tables`. The user-reported "error after split / clips
disappear" happens precisely in those bypassed parts. This test drives the real callback sequence and
asserts: both halves appear in the mapped timeline; the parent identity is gone from the derived tables;
every mutation invalidated the render version (otherwise sound stays on the old version); a second
delivery of the same model after the close is recognised as redundant ("the remap ran 4 times").

Contract: a batch of mutations collapses into one invalidation. Invalidating per call would advance
`revision` on every `create`, and any in-flight host enumeration would necessarily abort midway, which is
the mechanism of "the host hangs after a split / paste".

## `redelivering_the_same_geometry_does_not_invalidate_the_render_version`

Why tolerance and not `!=`: after converting to the project rate the host re-delivers the same geometry
and two numbers may differ only in the last digits. `!=` would judge such a callback as a change, so every
callback would `clear_renderers()`, `revision` / `render_epoch` would advance repeatedly, and every drag
would hit a run of "Conflict: host changed".

## `a_source_deactivated_for_undo_is_restored_on_reactivation`

Regression of issue 3: the old implementation refreshed only when `deactivate == true`; reactivating
(`false`) did nothing, so the source stayed at "deactivated + no PCM" and the UI showed "waiting for the
host to finish audio allocation". A background/foreground switch through the undo deactivation path has
this shape.

## `a_re_access_re_admits_the_cached_pcm_without_reading_again`

WP-6. The host jitters enable and disable on every batch edit or undo; disable only revokes the render
authority and keeps the edit-side copy. On re-enable the `Arc` must go straight back to the render
authority as Published, instead of going through `SourceRead::start` for a full re-read that is then
discarded as the same generation.

## `dropping_a_model_with_live_regions_revokes_its_identities`

The fallback regression of issue 2. The old `PluginRuntime::destroy` gave up the whole document when the
graph was non-empty: no region destroyed meant `destroy_document` did not run, `remove_document` did not
run, and the process-wide table kept the keys of a dead document. The next document hit `DuplicateRegion`
in `create_playback_region` on the same host pipe-domain addresses, the host never delivered any region
again, and the UI stayed at "waiting for host audio". The fallback path (the forced destroy of T5)
guarantees "after a best-effort destroy, `destroy_document` is always called"; `Drop` (the model released
directly without even `destroy_document`) must revoke too.

## `a_reopened_document_reclaims_the_previous_documents_region_key`

When a project is reopened the host reuses the same region addresses while the previous document may not
have finished destroying. This is exactly the user report "after reopening it shows only 'waiting for host
audio', and removing and re-adding the plugin fixes it": the key is a pointer value the host holds, and
when destruction is not leaf-first the leftover key stays in the process-wide table; judging it
`DuplicateRegion` makes `create_playback_region` return null and the host never delivers a region again.
Deleting the plugin makes the host rebuild the FX slot and obtain different pointer values, hence "delete
and add again fixes it". The test pins that observable fact.

## `host_tempo_and_bar_signatures_resolve_by_position`

Regression: `probe_host_musical_content` used to only log the entry counts and the plugin used the VST3
single-point tempo, so in a project with a tempo map the bar/beat grid was right only at the playhead. It
now really reads: tempo points give `(seconds, quarter)` and BPM derives from adjacent points; bar
signature points give only a quarter position and must be folded to seconds by tempo segments before they
can land on the timeline.

## `a_destroyed_region_leaves_the_session_tables_before_end_editing`

`regions` / `clip_ids` used to be rewritten only by `remap_and_log`, which runs only in `end_editing`. A
host read before the close then got the previous generation of the graph: the render path reported
`missing assigned clip identity`, the workspace projection missed new clips, and the user saw "edits do
not update ARA". The bridge's `end_editing` also returns directly when `content_readers` is non-empty
(almost always during long playback), so "wait for the close" does not always happen.

## `a_destroyed_region_sequence_leaves_the_session_tables`

`destroy_region_sequence` used to fall on the default empty trait implementation while `region_sequences`
is push-only: after the host deleted a track, its identity and its `params_by_root_track` entry stayed
until the document closed, so the user saw a track that no longer exists and its parameters still took
part in rendering. The test does not go through `create_region_sequence` because `CreateContext` is built
by the bridge in real callbacks and holds a runtime borrow; it sets up the post-create state and verifies
only destroy.

## `missing_sequence_attribution_publishes_clips_without_bricking_the_instance`

The earlier test set `ready.store(true)` by hand, bypassing `prepare_renderers`; that proves only "the
flag can be set", not "it comes back after failure". That input now maps successfully by order (see
`region_sequence_of`) instead of failing whole, so the test pins the new, more important property: missing
ownership information does not brick the instance, clips publish as usual, and `ready` is true.

## `a_model_update_without_end_editing_still_publishes_the_timeline`

Regression of issue 2: during project load or background restore the host may rebuild the graph without
sending begin/end. `model_dirty` + `flush_pending_model_updates` is the close point of that path; without
it `document.timeline` would stay `None` forever and region-to-item claiming and parameter recovery would
stall.
