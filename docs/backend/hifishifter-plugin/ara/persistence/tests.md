# persistence/tests.rs

Source: `backend/hifishifter-plugin/src/ara/persistence/tests.rs`

Rationale of the archive tests.

## `an_archive_round_trips_through_encode_and_restore`

Regression test: the persistence capability was never registered, so `storeDocumentToArchive` always
returned `kARAFalse`, every save told the host "plugin archive failed" and edits were lost on reload.
The test pins both ends: encoding yields a non-empty payload, and restore holds it at document level
until the close.

## `a_partial_store_keeps_only_the_selected_modification_parameters`

For incremental saves the host uses the filter of `storeObjectsToArchive` to hand out one or a few
modifications. With only the full archive registered, filtered calls got `kARAFalse` and the edit was
lost. Partial archives select by modification while the authority is stored by root track; the only edge
between the two is `track_bindings`. The test decodes back to `EditState` instead of reading JSON paths:
it asserts which roots survive, and a field rename must not turn it into a false green.

## `a_partial_restore_remaps_archive_ids_onto_current_ids`

The binding must be declared because `encode_partial` trims to "the root tracks this instance serves now";
roots without a binding are always dropped (better to carry less than to cut user data along guessed
edges). The test once wrote authority without binding, so the payload was empty and the test blew up at
the assertion. Its scope changed: it used to pin "curves are remapped by modification id". The authority
key is (root, param, project seconds); cross-document import remaps the track identity (done by
`reconcile` through bindings) and curves have no id to move. It now pins the other half: the payload is
really merged and carries its curves.

## `an_archive_arriving_before_the_graph_is_ready_is_held_not_dropped`

A Cubase user reported "after undo/redo ARA does not refresh, only removing and re-adding the plugin
helps". Undo is equivalent in ARA to an "archive restore + graph rebuild" session
(`ARAInterface.h:2938-2943`: a restore session is conceptually an edit session). The restore arrives
before the graph is ready: the SDK requires the host to configure the object's properties before
restoring its state (`ARAInterface.h:2922-2924`), so no renderer exists yet to merge into. The payload
must therefore stay at document level and must not be judged a failure. This path had no test: changing
"no owner" into "return Err" would make the host believe "plugin archive failed" and the restore would be
lost while the user keeps editing with the old curves.

The payload comes from another document because storing and reading back the same document is recognised
by the echo criterion as "the host hands back what I just gave" and ignored; that is the correct G5
behaviour, while this test pins "the payload is not dropped when there is no owner".

`ready` is what `ensure_loaded` uses to judge "did the host deliver the input"; a false value is a
Conflict, and only `prepare_renderers` sets it true (`ARAInterface.h:2954-2958` asks the plugin to
"restore as much as possible" rather than kill the instance).

## `a_partial_archive_is_merged_before_the_full_archive`

The SDK rule: "if the host splits the restore into several calls, each call restoring some audio source
state must come at the same time or before restoring the audio modification state depending on it"
(`ARAInterface.h:2925-2929`). In this plugin a partial archive merges by key (overwrites only the keys it
carries) and a full archive replaces everything. Merging the full one first would let it wash out the
partial payload: the user sees "only some parameters returned after undo". The test queues both and
asserts both are present after the close.

It asserts the authority table and not `params`: merging a full archive goes through the owner's
`merge_pending_restore` (it requires assigned roles and bindings), an existing `render/extension` path
with its own tests. The order is visible only through whether the partial payload's keys survive; so no
owner is bound here (`params` would not change) and only "key merge loses nothing" is verified.

## `a_failed_partial_restore_leaves_the_instance_serving`

The SDK convention for `restoreObjectsFromArchive` is "restore what can be restored, do not treat it as an
error" (`ARAInterface.h:2954-2958`), and archive state whose persistentID does not match the current graph
is simply ignored (`:2950-2952`). In cross-document import "the modification was restored but its source
changed" is a case the SDK says may happen (`:2930-2933`). If the failure pressed `ready` back to `false`,
`ensure_loaded` would return `Conflict: host changed` and `ready` can only be set by `prepare_renderers`;
unless the host resends `endEditing` the instance never returns (permanently bricked, the user's "only
removing and re-adding the plugin helps").

A payload that cannot be decoded is ignored with success: the host treats a restore failure as "the whole
document restore failed" and aborts region delivery. Losing one undecodable edit is a local loss, while
leaving the host stuck in `awaiting_regions` makes the whole project unusable.

## `parameter_changes_are_queued_for_the_host`

The host saves only what "it knows has changed". The plugin used to never notify any persistent state
change (`mark_*` appeared zero times in production code), so hosts storing deltas lost data.

## `archiving_degrades_to_a_valid_payload_while_the_host_graph_is_not_ready`

The contract changed: the host takes an error from `storeDocumentToArchive` as "plugin archive failed" and
some hosts then skip this state. Storing a slightly stale or slightly empty payload is always better than
making the host lose the whole block of state.
