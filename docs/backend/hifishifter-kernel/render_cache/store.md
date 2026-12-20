# store.rs

Source: `backend/hifishifter-kernel/src/render_cache/store.rs`

Disk storage layer of the render cache: directory layout, atomic writes, scanning and cleanup.

## Directory layout

`v1` is the format generation; on a breaking change the generation is bumped and the old
directory is abandoned as a whole.

```text
<root>/v1/rendered/<first 2 hash chars>/<hash>.hsrc
<root>/v1/tension/<first 2 hash chars>/<hash>.hsrc
<root>/v1/noise/<first 2 hash chars>/<hash>.hsrc
```

Sharding keeps the entry count of a single directory in the low thousands (avoids degraded
filesystem traversal). Each variant has its own directory because the invalidation conditions
differ (tension depends on base + tension curve, noise is independent of the formant), so each
must be hit and reclaimed independently.
