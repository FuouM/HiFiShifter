# mixdown/decode.rs

Source: `backend/hifishifter-kernel/src/mixdown/decode.rs`

## `decode_cache_key`

Folded only on Windows: NTFS and common FAT systems are case-insensitive and both separators are
equivalent; when one file appears on two clips in different spellings (different case or
separator), the raw key would turn dedup into two decodes. Unix file systems are case-sensitive,
and folding there would wrongly merge two really different files.

## `DecodeCache`

Only paths referenced by two or more active clips are cached, because cached PCM lives until the
end of the mix (peak = sum of shared files; one hour of stereo is about 1.27 GB), capped at
128 MiB. The reference count is taken over `ClipPlan::Active` clips, the same value the main loop
consumes, so a clip that is skipped (muted, silent track, zero gain, invalid length, outside the
render window) can never inflate the count.
