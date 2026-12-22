# placement.rs

Source: `backend/hifishifter-plugin/src/host/reaper/placement.rs`

Where this instance is attached in the host: on a track's FX chain, on a take's FX chain, or
nowhere.

## Why placement must be modelled explicitly

REAPER's ARA support has two insertion positions: track FX (the FX chain of a `MediaTrack`) and
media-item take FX (the chain of a `MediaItem_Take`). The plugin's object model has been "document
= project, region sequence ~ track, playback region ~ clip" from day one, and under track FX these
three layers map one to one onto host objects, so all "find the host object" code could ask a
single question: "who is my track".

Take FX breaks that mapping: an instance owns the audio of **one take** only, and the same track
can hold any number of takes with their own instances. "My track" is then the item's host track
and "my host object" is one take; the two are no longer equivalent. Wherever the former replaces
the latter (bypass, manifest, import, track creation, write-back) the wrong object is addressed,
and a failed query is folded into `Unknown` or silently skipped: the feature seems present but
never takes effect, and no log line names the position. This module is the single source of that
position.

## Decision order

Strong evidence first, weak evidence after:

1. `parent(2)` is a take verified by `ValidatePtr2` and its `TakeFX_*` chain holds this plugin
   => take-side candidate;
2. `parent(1)` is a verified track and its `TrackFX_*` chain holds this plugin => track-side
   candidate;
3. neither => `HostPlacement::Unbound` (behavior identical to before the change: no rewriting, no
   gating).

When both hold, `resolve` decides by its ambiguity rule.

## Why re-evaluate after every bind

The host may reuse the same processor instance for another document when a project is reopened
(this is what `rebind_generation` counts), and the placement may change with it; the same instance
may even be inserted as track FX first and then moved onto a take by the user. A never-invalidated
`placement` cache would carry the first verdict to the next, and that wrong verdict makes a take
instance read the track chain (back to the original bug).

## `HostPlacement::Unbound`

"No position" must be told apart from "position is a track": the former restores all pre-change
behavior (no gating, no rewriting), the latter narrows by track rules. That is why it is a
first-class value and not `Option::None`.

## `PlacementCache`

`Unbound` means both "never asked" and "asked, truly nothing". The former must trigger a lazy
evaluation; the latter must not (otherwise every bypass sample runs a full probe on the host
thread). `resolved` carries the difference.

## `TakeProbe::span`

Ambiguity resolution must answer "do all regions assigned this round lie inside this take's
item", the only evidence that tells "a take instance on an item" from "a track instance on the
same track".

## `PlacementProbe`

Non-matches are kept as well: the diagnostic line must say which two chains were looked at, how
many FXs each had and how many were this plugin. Without them the next bug report is guesswork.

## `resolve`

When both chains hold this plugin (one track carries a track FX instance and a take FX instance),
it is take FX only if all regions assigned this round lie inside the item of the `parent(2)` take.
The criterion is asymmetric: misjudging a track instance as take FX leaves its manifest with a
single take (the whole track disappears, the user sees it at once), while misjudging a take
instance as track FX merely returns to today's conservative behavior. So with no evidence choose
the track.

## `regions_inside`

Region and item boundaries are computed in the host from the same sample points, and float
recomputation differs by about 1e-9. The 1 ms margin (far below any meaningful edit precision)
neither lets "the whole group sits on another item" through nor turns a take FX into a track FX
because of a last-digit error.

## `NativeHost::placement`

A stale reading is acceptable: its readers are capability bits and manifest scope, both
re-evaluated on the same refresh chain (`resolve_placement` runs right before them). Another trip
to the host thread for one capability query gains nothing.

## `NativeHost::take_chain_owner`

The `parent(1)` of a take FX may not be the item's host track (it can even be null). The only
reliable source of the track is the edge `GetMediaItemTake_Item` -> `GetMediaItem_Track`, not the
"currently selected track".

## `NativeHost::resolve_placement`

`regions` are the playback spans of the ARA regions assigned to this instance this round. They
only disambiguate when both chains hold this plugin (see `resolve`). The caller is the
bind/manifest refresh path, the only layer that knows both where the regions fall and who the host
objects are.

## `NativeHost::report_placement`

The WARN-level line is emitted only when the reading changes: it is the self-evidence for the next
bug report. It is deduplicated by fingerprint because `resolve_placement` runs along with the
manifest refresh (about 10 Hz); unconditional output would make it a second flood source, and the
cost of flooding is that real reading changes get buried.

`Unbound` is logged at DEBUG: having no track / item / take target is the normal shape of an
editor/view instance (it should have no host object). Reporting it as WARN would make every editor
instance contribute a "fault" on every evaluation. When a write-back really lacks a target the
command layer reports it separately.

Capability bits must be logged together with the freshly evaluated placement: take FX and track FX
can do different things (take FX cannot create tracks / import / create MIDI items), and "can this
position write MIDI" is the criterion of the REAPER MIDI probe. Logging with the cached
`placement()` elsewhere prints the `unbound` set before evaluation, writing "unknown" as
"everything is possible" (observed: one log first showed `placement=unbound midi_create=true`
and only afterwards `take-fx`).

## `NativeHost::validate_object`

`ValidatePtr2` is an optional enhancement (same rule as `GeometryApi`): old hosts may lack it, and
making bypass unreadable for that reason would turn an optional enhancement into a hard
dependency. Without it the behavior equals the pre-change one, which never validated this pointer.
