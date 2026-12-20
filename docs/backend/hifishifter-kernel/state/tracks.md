# tracks.rs

Source: `backend/hifishifter-kernel/src/state/tracks.rs`

The track command layer of `TimelineState`: add, remove, move, clone, order, tree
normalization, selection, and root-track resolution / gain computation. The recursive track-tree
operations (normalize / walk / place) are self-contained, so they live in their own file. The
methods were moved mechanically out of the giant `impl` block in `model.rs` with zero behavior
change; the type definitions still live in `super::model`.

## `TrackOutputGain`

This is the only definition of how a track fader, mute and solo affect sound. The app playback
snapshot, the offline mixdown and MIDI audition must all read from the same result. If each of
the three kept its own copy of the parent-chain and solo-priority rules, they would sooner or
later drift apart ("same fader position, different loudness when auditioning").

## `TimelineState::root_track_map`

Why it exists: `resolve_root_track_id` walks the parent chain on every call, with a `to_string`
allocation and a linear `find` over `tracks` per hop. It is called repeatedly in per-clip hot
loops (`build_snapshot`, `handle_update_timeline`, `schedule_stretch_jobs`), so the total cost is
O(clips x tracks x depth). Building the map once makes each later lookup O(1).

Relation to `resolve_root_track_id`: the two must have identical semantics; `tests/root_track_map.rs`
compares them case by case. `resolve_root_track_id` returns the id itself (not `None`) for an
unknown track id, so consumers must write `map.get(id).copied().unwrap_or(id)` to be exactly
equivalent.

Cycles: when the parent chain is cyclic, `resolve_root_track_id` only stops through its
`safety > 2048` counter, and where it lands depends on the parity of the iteration count, so
there is no meaningful semantics to preserve. This function stops at the current node inside the
cycle as soon as it revisits a node, so the build always terminates.

## `TimelineState::add_track_tree`

Why it must be a batch: `add_track` runs `normalize_track_vec` after every track, and that
reorders the whole Vec and rewrites every `order`. Creating N tracks is O(N^2) comparisons plus
N IPC round trips carrying a full `TimelineStatePayload` snapshot (the frontend can only await
serially, because the orphan repair in `normalize_track_vec` requires parents to exist before
children). Creating 48 tracks therefore cost 48 full snapshots. This method normalizes once
after the whole tree is built, reducing the round trips to one.

Why parents are described by index rather than id: the caller cannot know the new track ids
before creating them. Describing the tree by index lets one call describe all of it. The cost:
a parent must come before its children (DFS pre-order); otherwise `parent_index` points at an
entry that has not been created yet and the node is treated as a root track.

Placement: `insert_index` is the root-level target position of the first root track of the
tree; later root tracks follow it in order (`place_track_among_siblings` means "the index-th
position among siblings").

Selection: the first root track is selected. `add_track` selects the last-created track
(usually a child), which does not answer "where is the thing I just imported".
