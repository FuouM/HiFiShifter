# host_link.rs

Source: `backend/hifishifter-plugin/src/render/extension/host_link.rs`

ARA render inputs: geometry and PCM come from the live host document.

## `ara_render_input` notes

* Tracks come from the per-model-settle cache (`refresh_workspace_tracks_locked`), a single `Arc`
  clone. The old path called `workspace_timeline_locked` directly although only its `.tracks` were
  needed: it clones the whole published timeline, re-projects host mute / take facts / musical context
  and solves the whole parent chain, once per instance, i.e. for 52 instances in one
  `apply_workspace_edits_with_progress`. Without a cache (first round / timeline not published) it falls
  back to that path, slow but correct, and those cases happen once anyway.
* Host take facts are seeded here too: the render path does not go through the clip filtering of
  `workspace_timeline_locked`, while `assigned_timeline` reads `document.timeline` (the ARA mapping
  product) and ARA has no direction bit / loop source / channel mode (`ara::mapping::LOST_FIELDS`). Not
  seeding made reversed clips render forward (report: "in HiFiShifter reverse is recognized as forward").
  Same discipline and reason as scale seeding (`project_scale_notes`).
* Geometry must come from the same inventory (`project_host_item_geometry_locked`): moving an item
  causes no ARA settle, so the position in `document.timeline` lags one step while the editor reads the
  REAPER inventory; without the override "the GUI moved but the sound did not".
* Render and GUI share one source: derived originals live only in the baseline layer
  (`DocumentSession::baseline`). Without this step `project_local` gets an empty `pitch_orig`, the default
  of unedited frames degrades to 0 and the renderer loses the "source pitch" reference: the user sees the
  parameter line drawn but not one sample changed. The baseline is installed after apply because apply
  creates the root's parameter entries, and an earlier install would be blocked by the "empty target" entry.
* Edits without a baseline must not render: with no `pitch_orig` there is no source pitch, so the renderer
  would "apply" the user curve to a reference-less chain and the output would be sample-identical to the
  original audio (UI says applied, nothing changed). Wait for analysis (the actor retries) instead of
  silently degrading. Edit evidence is checked from both sources (the authority table, or only the display
  arrays after an old save restore / app import). Only two are used because `pitch_edit` is the analysis
  target curve when unedited, so non-empty does not mean modified (test fixtures and "draw then analyse"
  look like that); using "curve non-empty + original empty" judged normal loads as "waiting for analysis"
  and stalled three automatic-apply cases. The authoritative evidence is the anchor layer of the authority
  table plus `pitch_edit_user_modified`.
* The frozen `edits` snapshot is read, never re-locking `document.edits`: the function runs inside the
  caller's short transaction where `edits` is the snapshot frozen at that moment (all call sites write
  `document.edits.lock_or_recover_ranked(sync::LockRank::Edits).clone()`). Locking the live table would
  read a different generation than the other inputs and would self-deadlock where the caller still holds
  the lock (`Mutex` is not reentrant), stalling the whole render path.
* A vanished region is skipped: `ok_or("assigned region disappeared")?` + `collect::<Result<_,_>>()?`
  once failed the whole `ara_render_input` when ONE assigned key was missing from `regions` (the host
  destroyed the region before the assignment was revoked), so `prepare_job` published no snapshot, the
  sound stayed on the old version and the UI showed only an internal error. `keys` and `regions` must stay
  the same length and order (they enter `RenderInput` together), so both are filtered together.
* Reversed clips must go through the kernel. Unedited, unstretched clips without fade delegation use the
  `mix_plain_regions` passthrough (`RenderInput.timeline = None`), "play the ARA-authorized PCM as is";
  but ARA gives forward PCM and reversal happens only in the kernel's `render_mixdown_internal`
  (`reverse_interleaved_frames`); without pushing reversed clips into the kernel they play forward (field:
  output = source window forward). "Facts not yet arrived" must also go through the kernel: direction /
  loop source / channel mode are inputs ARA cannot express (`ara::mapping::LOST_FIELDS`) and only the host
  inventory has them, and the passthrough does not process them, so in the window "host has the native
  extension but the inventory has not refreshed" a reversed clip's `reversed` is still the default false
  and plays forward: waveform and buttons look right, the sound is wrong, and nothing hints at it. The
  condition is "native extension present and inventory not yet arrived", not "inventory empty": when the
  host never provides these concepts (ARA-only) forcing the kernel gains nothing and only costs a second
  computation and another work buffer.
* The project rate is passed because without a kernel render `mix_plain_regions` needs it to fold the
  host's "project-rate seconds" back into the source's own seconds (see
  `RenderInput::project_sample_rate`).

## `assigned_timeline` notes

* Clip ids fall back to the region key (see `clip_id_for`) because region assignment precedes the
  `clip_ids` recompute, and rendering must not fail in that window.
* An invalid key is skipped, not fatal: `clip_id_for` returns `None` only for key == 0. The old
  `ok_or(...)?` + `collect::<Result>()` let one invalid key fail the whole `assigned_timeline`, the shared
  entry of `ara_render_input` / `merge_pending_restore` / `encode_state`, so no snapshot was published
  and saving the state failed.
* The scale is seeded here too: the render path does not go through the clip branch of
  `workspace_timeline_locked` (it clones the raw ARA timeline and borrows only the `tracks` of the
  latter), so seeding only there leaves the render with the default C major, "UI shows Gb, kernel renders C".
* Tracks with an assigned sequence but no clip stay: empty folder tracks, children with only muted items
  or PCM not yet authorized are parameter roots, consistent with `add_group_view_tracks` (an empty parent
  track can host the parameter-group algorithm). No unrelated track leaks: the edge comes only from the
  host's real `createRegionSequence` keys (`sequence_track_index`) and only for sequences this owner has
  been assigned; tracks are never invented from name / position / index.
