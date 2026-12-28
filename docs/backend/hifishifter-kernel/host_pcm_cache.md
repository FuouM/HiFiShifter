# host_pcm_cache.rs

Source: `backend/hifishifter-kernel/src/host_pcm_cache.rs`

Content-addressed disk cache of the host's mono synthesized PCM (material handed over by the
host via ARA). It is not used by the file-app cache and is never called on the realtime
thread. It validates the full content / model key and a full payload digest, uses a fixed
quota and atomic replace; a cache failure only falls back to the original inference.

## Why "ARA" no longer appears in names

What it caches is the intermediate product of "the PCM the host handed over, after the
processor", which has nothing to do with ARA itself (the capture path does not go through it,
though both are host material on the plugin side). Previously the directory name, the magic
and the hash salt all carried `ara`, and the override variable was named
`HIFISHIFTER_ARA_CACHE_DIR`: one concept spelled "ARA" in four places, so changing one place
would miss three. It is now unified as `plugin` / `HFS...`.

Renaming everything is safe because this is a recomputable cache: old entries that cannot be
read are simply dropped and recomputed once.

## `is_unworthy_output`

An all-zero output is almost always "silence rendered because F0 was unavailable", not real
silent material. Writing it to the disk cache would make every later render hit the same bad
result, even after the analysis is later completed (so the field symptom was stubborn and
independent of whether the analysis was filled in). The cost of skipping is only recomputing
once next time.

## Not on wasm

The wasm module has no writable directory (WASI has no temp dir, and asking for it panics), so
loads miss and stores do nothing there.
