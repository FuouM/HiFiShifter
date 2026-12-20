# types.rs

Source: `backend/hifishifter-kernel/src/param_blocks/types.rs`

Source-domain identity and user edit overlay of param blocks, plus the derived view types.
`projection` consumes only the source-domain types; `compose` produces `ParamBlockView`;
`editing` only rewrites `ParamBlockEditSet`. No absolute project frame may appear in
`UserParamBlock`; absolute frames are derived results in `ParamBlockView` only.

## `ProjectedBlockKind`

`Grouped` has exactly one meaning: a reversible group (`UserParamBlock::grouped_from` is
non-empty). Its geometry is a union of "several members + one snapshot", so splitting
horizontally or stretching has no unique solution and the group must be ungrouped first (the
kernel rejects with `grouped_locked`).

It is unrelated to how many members a run has. A multi-member run (a block dragged by hand
across two adjacent Clips, or the two halves left after cutting a 2-member block) is just a
geometric fact and does not affect edit capability: splitting has a unique solution (find the
member containing the cut point and split it in the source domain), and so does stretching.
Tagging such a run `Grouped` would make the UI silently disable a path that is actually
correct ("the playhead is inside the block, yet it cannot be cut").
