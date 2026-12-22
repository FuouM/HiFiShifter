# cache.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/cache.rs`

Global per-clip pitch + level result cache: the content key, the content-generation registry,
the byte-budget LRU, the inflight set, the file-signature TTL cache and the "unproducible"
negative memory. Moved here from the former `pitch_clip.rs`.

## Result cache

Each entry is the pitch + level curve of the **whole source file** (full-analysis strategy:
the key contains only the source content signature, trim/rate changes are applied on demand at
assembly time). A long source can reach several MB per entry, so the cache must be bounded by
both entry count and bytes, in line with the other PCM caches (`ByteBudgetCache`).

Why it must be a true LRU: the old implementation evicted with `HashMap` + `keys().take(n)`,
and `HashMap::keys()` iterates in hash order, i.e. random eviction. A large entry that was
just computed could be evicted immediately, and since the key is a deterministic hash the next
schedule misses and decodes + infers the whole file again, causing thrashing.

The default byte budget is 1/16 of the PCM budget (1 GB -> 64 MB). Pitch curves are two
orders of magnitude smaller than PCM; following the existing ratios in the repo (formant 1/8,
synthesis cache 1/2) a more conservative value suffices, and 64 MB holds dozens of long
curves. `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` means "unlimited entries"; LruCache needs
a finite capacity, so a large value stands in and the byte budget is the real bound.

## `source_path_is_readable`

Why it is asked: the original line (`pitch_orig`) can only be assembled from the **analysis
side**, which reads materialized real files. In the render view `source_path` is the host's
**source handle** (ARA `AudioSource.persistentID`), not a path; assembling the original line
from it only gives a column of 0s, and a "column of 0s marked as ready" baseline would be
taken by the render gate as "the original line exists", so the first render goes to the
vocoder with an empty reference (the user hears "the parameter line is drawn but the sound did
not change"). The criterion is the same implementation as the scheduler (same 10 s TTL
cache), with no extra stat.

## `clip_pitch_key`

The content key of this clip: the single key construction point of the repo.

Why the signature has no timeline / root track / clip media fields: see
`ClipContentIdentity`; the key may only be computed from **one identity**. The earlier
signature required callers to pass the clip in, so every call site read `source_path` /
`content_id` / `source_file_fingerprint` from the clip itself, and those three fields are
**view-dependent** (in the render view `source_path` is the ARA source's persistentID, in the
editor/analysis view it is the file path of the materialized analysis copy). The same content
then computed two keys while the cache has only one slot: analysis wrote under key A and
rendering read with key B, "write succeeds, read finds nothing".

Why `length_sec` is still looked at: it is not part of the key but the criterion for "does
this clip have analyzable content": a zero-length clip has no frames to analyze, and
returning `None` early lets the scheduler skip it.

## `CONTENT_GENERATIONS`

The single authority of content generations: token -> generation.

Why generations live here and not in `ClipContentIdentity`: a generation answers "did this
**content** change", not "what does this **clip** remember". Putting it in the value object
would require every view to copy it, and views diverge by nature (the editor view's
`source_path` is a materialized copy, the render view's an ARA persistentID), which is the
defect class being eliminated. In a process-level registry the publisher writes once and all
views read the same copy, so the key is structurally unique. Lifetime: process-level; the
publisher (ARA model / Capture) writes it at the moment the content changes generation.

Bounded: tokens are content identities and a long session may see many (one per material
swap). Above 4096 the whole table is cleared; the cost is "re-analyze each source once", the
benefit is that this table can never become a second memory leak.

## `CONTENT_KEY_NAMESPACE`

Identity to key: the only key construction point; change the key composition only here. Why
the key is a readable string rather than a hash (two reasons, both bitten on real machines):

1. Content generation must be able to invalidate by content. The publisher says "the content
   of this source changed", and the cache is stored by key; a hashed key cannot be reversed
   and the only option would be to clear the whole table (re-analyzing everything). A readable
   key turns "evict by content token prefix" into a linear scan whose cost is proportional to
   the one that really changed.
2. Diagnosis must be visible at a glance. The most expensive log line on site is "the two keys
   differ", and two 64-bit hex strings answer neither "where do they differ" nor "which view
   computed this". A readable key writes the token and generation into the key, and one string
   comparison locates the difference.

## `get_clip_level_global`

Clones only `level`: the caller (`dyn_analysis`) does not need pitch. The old implementation
cloned the whole entry (both full-length curves of pitch + level), copying several MB for
nothing on every assembly of a long source. It also does **not** compute synchronously on a
miss: callers should trigger async precompute via `schedule_clip_pitch_jobs` beforehand.

## `clip_pitch_cache_key`

Why this accessor exists: two places need it and both must use **the same ruler as the
cache**: the write point after analysis (`store_clip_pitch_cache`) and on-site diagnostics
("where do the keys computed by the two views differ"). Letting each recompute would write the
key composition three times.

## `store_clip_pitch_cache`

Revoking negative memory: this content produced data now (for example the file was temporarily
unreadable the last time), so the conclusion "it cannot produce an original line" no longer
holds. Keeping it would make the render gate keep passing degraded renders, and the user would
not hear processing results that could already be computed.

## `GLOBAL_UNPRODUCIBLE`

Content keys already **proven unable to produce** an original line (see
`clip_pitch_analysis_can_be_produced`).

Why a "negative memory" is needed: the render gate asks "do we wait for this root's original
line". Waiting is right (the original line is one of the render inputs) but it **must be
bounded**: once the scheduler has proven that this content can produce nothing (source file
missing, analysis finished without any data), continuing to wait means waiting for something
that will not come. Rendering never runs and the user sees neither processing results nor
progress (user report: the status bar stuck on "applying automatically", the drawn parameter
line never took effect).

It is recorded on the **content key** and not the clip id: the ability to produce is a
property of the content (source file) and has nothing to do with where it sits on the
timeline, and a different material is naturally a new key.

Why the gate does not write it itself: the gate is a pure query. This memory is written only
by the **scheduler and producer side**: they are the evidence source for "already tried and
really cannot produce".
