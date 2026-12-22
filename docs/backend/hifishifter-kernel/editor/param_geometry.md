# param_geometry.rs

Source: `backend/hifishifter-kernel/src/editor/param_geometry.rs`

Host geometry change to parameter-run placement transform. Lock only affects **one geometry
transaction**: when off, only the geometry log is updated; when on, only `placement` and boundary
splits change, and `values` do not move by a single byte.

## Classification contract (the full semantics of "lock parameter line")

A geometry change has only three possible outcomes, judged purely from **three facts given by the
host**:

| Change | Criterion | Parameter line |
|---|---|---|
| Move | source window unchanged, project start changed | shifted as a whole |
| Stretch | **playback rate** changed and project duration changed | scaled by the old/new duration ratio |
| Other | none of the above | **stays in place** |

"Other" includes trim, **split**, slip, reverse, loop toggle and source swap: they change "which
part of the material this clip exposes", not "the material was stretched or squeezed". When the
user cuts an item in two, each half still plays the original-speed content of the original time
span: **a split is not a compression**, and the parameter line must not move at all.

Why the rate must be a host reading rather than a quotient: `source window span / project
duration` equals the rate only when "the source window is the consumption window". A **looping
source** (REAPER `B_LOOPSRC`, the default for new items) has a source window of
`[anchor, media end)`, much longer than the consumption window, so any length change alters this
quotient. Classifying a split as a stretch on that basis squeezes the whole parameter line into
the new length: the user sees "split an item and its parameter line is compressed into half of
it". The rate is a quantity the host reports itself, and neither split nor trim changes it, so a
split can never masquerade as a stretch.

Why the threshold is not 1e-9: see `crate::host_value`. An f32 round trip and sample quantization
produce a relative error of about 1e-7; judging "did the rate change" with an absolute threshold
would treat rounding as an edit.

## `GeometryKey`

Why not `clip.id`: the presentation-layer id migrates between `ara-region-{key}` and
`ara-item-{guid}` (see the claim loop of `ara::model::remap_and_log`). With the id as key, one
migration makes the geometry log lose one entry and gain another, so the next move cannot compute
a Move, and the user sees "the lock was on but behaved as if off".

Why the item GUID comes first: a GUID survives sessions and **does not change when moved**; the
region key is stable only within this session; `clip:{id}` is just the last resort (the
`ara-clip-N` form).

## `ClipGeometry::rate`

The clip's effective playback rate (`Clip::playback_rate`, item rate x take rate). It cannot be
derived as `source_duration / project_duration`: that quotient equals the rate only when "source
window == consumption window", while a looping source's window is `[anchor, media end)`, much
longer than the consumption window, so any length change (split, trim) changes the quotient. The
classifier would then judge a Stretch and squeeze the whole parameter line into the new length.
The rate is the host's own reading and split/trim do not change it.

Value convention: the same function as the render key (`crate::render_key::clip_playback_rate`);
invalid values count as 1.0, consistent with the realtime engine. Writing it twice would produce a
mismatch such as "render at 0.5x, geometry classified at 1.0".

## `ClipGeometry::trace_facts`

Why it exists: for reports of the "lock parameter line did not take effect" kind, the only
criterion is **how the two windows of this frame differ**. The old log wrote only
`deltas=[item:{GUID}:stretch]`: it said "judged as stretch" but not which term made it so, so
diagnosis had to be reverse-engineered from the code, while the real answer (a looping source
window does not shrink with the length, so the quotient rate doubles) hid in the numbers that were
dropped.

## `classify`

Every comparison goes through `host_value::compatible`: these quantities come from a host f64 /
model f32 round trip, where a relative error around 1e-7 is **normal**, not an edit. A criterion
that is too strict costs not "one less refresh" but judging a split as a stretch (see the module
notes above and `ClipGeometry::rate`).

## `GeometryDelta::contains_old`

Why half-open: only the **cells** covered by the window `[start, end)` may be moved. Sample i owns
`[t_i, t_i + spf)`, and a sample exactly on `end` is really the first cell of the next material. A
closed interval would carry that cell along, and the user would see "after moving a clip, the line
behind it lost its first frame". The criterion shares its source with
`PlacedRun::value_at_project_sec`; see `param_authority::window_covers`.

## `TransformReport::touched_roots`

The root tracks this geometry transaction touched (old and new sides). Why not derived from
`authority.roots`: a stretch can land on a root that **never had a line drawn**. Then
`authority.roots` is empty and the transaction returns a default report early, yet the original
line must still be reassembled for the new layout (that is the reported "after stretching, the
original line does not move"). The report answers "what did I change"; this field answers "whose
world changed", and the two must not be mixed.

## `apply_geometry_transaction`

All Move/Stretch deltas form one atomic transaction: either all are applied or the authority stays
as it was.

- Record "whose world changed" before any early return: the three early returns return an
  **empty** report, while the caller must still know which roots need reassembly.
- With no edits at all the geometry transaction must be a pure no-op. Otherwise "moved a clip, but
  this track never had a line" would also advance `authority.revision`; that generation is part of
  the render guard, so every host move would make in-flight renders superseded (another cause of
  "not applied yet").
- Ghost guard: every frame of a Move/Stretch must land at the new position; any dropped frame
  (for example a negative target start) leaves an unmovable "ghost" at the old position. It is
  better for the whole stroke not to take effect than to leave half a line.
- Copy runs on the moved targets, but its source data is the snapshot taken before the transaction
  began.

## `same_content`

Why this is the pairing criterion: the host may destroy and rebuild a region when moving or
dragging across tracks, which changes the clip identity, while "source file + source window + rate
+ direction + project duration" stay identical item by item. A "disappear + appear" meeting this
is a **Move**, not a "copy".

Why the project duration must also be in the criterion: move and copy both carry the **whole**
same material, so the length is unchanged. If the length changed, it is not "the same clip with a
new identity" but an edit that changed both length and position; handling it as a move would
**translate the curve without scaling** (length changed, curve spacing did not), which is worse
than doing nothing. It is better to leave this frame unpaired and compute once the geometry
settles in the next frame.

## `GeometryFrame`

Why `complete` is needed: "this frame did not see some clip" has five normal sources:
presentation-layer filtering, scope temporarily empty, workspace identity migration window, track
fully muted, `is_well_formed` failing. Treating all of them as "the clip was deleted" would let
the geometry log be **emptied by an empty frame**, which is the number one cause of "lock stopped
working". Only when the enumerator explicitly declares "this frame covered every object" may
unseen entries be dropped.

### `GeometryFrame::incomplete_reason`

The `[geom] ... complete=false` line is the first scene of "the lock seems not to work", but it
can only say "incomplete", not "incomplete because of whom". The five known sources need different
handling (filtering must change the filter, an empty scope must wait for authorization, an
identity migration window just needs a retry...), and without a reason one must read the whole
call chain. This field is the single landing place of that reason.

## `GeometryJournal::diff`

Three substantive differences from the old implementation:

1. **No pruning inside `diff`.** "Not seen" does not mean "deleted". The log advances only in
   `commit` / `observe_only` (that is, "this round was really processed") and only a complete frame
   drops entries.
2. **Disappear + appear pairs into a Move.** Identity migration (region to item GUID) and "a move
   where the host destroys and rebuilds the region" both look like "one disappears, one appears"
   with an identical content window. The old implementation treated that as Copy, so the source
   stayed and a line was left at the old position forever.
3. **Copy holds only when the source is still in the current frame.** In a real copy/paste the
   source is necessarily still there; if the source is gone it is a move, not a copy.

When several candidates exist the frame is not paired (better not to move than to misplace). It
may still be a move, so it must never be treated as a copy in the same frame; otherwise the source
stays and the old position keeps a line forever.

## `GeometryJournal::commit`

Called only after a successful transaction. A complete frame replaces the log wholesale (vanished
entries are dropped with it); an incomplete frame only takes the **union** and never drops a live
clip just because "this round did not enumerate it".
