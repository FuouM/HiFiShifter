# ara_mapping.rs

Source: `backend/hifishifter-plugin/tests/ara_mapping.rs`

ARA mapping tests plus a sample-by-sample render comparison.

The first half is the field-level lossless / degraded tests moved over from probe Task 3. The
second half is the Step 6 the probe **could not do**: hand the mapped `TimelineState` to the
real kernel for rendering and compare it sample by sample with "a hand-built timeline of the
same content". Both are possible now because `hifishifter_kernel` exposes
`render_mixdown_interleaved`.

## Fixture directory

Test fixtures are committed with the crate. Why not under `probe/`: the fixtures were
originally in `probe/ara/{captures,fixtures}`, and `probe/` was deleted wholesale as a
throwaway development tree (together with the SDK cache), so this test went **silently red**
on CI: it read a path that no longer existed. The fixtures now live in the crate's own
`tests/fixtures`, and the test no longer depends on any directory outside the repository.

## Zero-length regions

Why the criterion changed: a zero-length region is a **local** problem (the product of a split
exactly at a boundary). It used to make the whole mapping `Err`, which turned
`DocumentSession::ready` into `false` and bricked the whole instance permanently. Now regions
are skipped one by one: the bad one produces no clip and the others proceed.

## Region alignment

`remap_and_log` hangs the clip identity back onto the region key. If a caller aligned by
"zip the document order with the surviving regions", any skipped region before them would
misalign everything and attach identities to the wrong clips. `clip_regions` carries the
alignment information for exactly this reason.
