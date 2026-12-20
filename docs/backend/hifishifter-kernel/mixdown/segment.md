# mixdown/segment.rs

Source: `backend/hifishifter-kernel/src/mixdown/segment.rs`

## `SegmentBuf`

Not always `Vec<f32>`: a formant cache (`formant_cache`) hit returns an `Arc<Vec<f32>>`, and the
read-only paths that follow (time-stretch input, the mix loop, render-cache backfill) can share
it directly. The old implementation `.clone()`d unconditionally, so every hit clip paid for a deep
copy of the whole stereo PCM. Only when mutation is really needed (pitch edit, breath mix-in) is
it materialized with `into_owned()`.

`SegmentBuf::as_mut` must materialize rather than edit in place: the `Shared` Arc shares one
buffer with the formant cache, so in-place modification would poison the cache entry. Only when
`try_unwrap` succeeds (the cache has evicted it and this is the only copy) is zero-copy in-place
editing allowed.
