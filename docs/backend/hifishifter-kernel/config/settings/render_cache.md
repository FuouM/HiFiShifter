# config/settings/render_cache.rs

Source: `backend/hifishifter-kernel/src/config/settings/render_cache.rs`

## `RenderCacheSettings`

The render cache writes the synthesis result of a whole clip (including the breath stem) to
disk by content hash, so "reopen the project" no longer re-synthesizes unchanged clips. Every
item corresponds to one adjustable item of the management panel; capacity and age are clamped
by `normalized()` so corrupted config values cannot run the cache away.

### `RenderCacheSettings::min_clip_secs`

Clips shorter than this are not persisted (seconds; **0 = no lower bound, factory default**).

Duration is not a proxy for render cost. The cost is dominated by the **fixed** stages of
model inference / decoding / resampling and is almost independent of clip length (measured:
a 0.2 s clip 158 ms, a 0.45 s clip 203 ms, 3x the duration for 1.3x the time), while storage
cost is linear in duration. So a "filter by seconds" rule removes exactly the most
cost-effective class: short clips return about 2.3 times the render time per KB of long ones.

This criterion shipped historically as `0.5`, which made 175 of the 465 clips (37.6%) of one
project impossible to persist, re-synthesized on every open, while they were worth only about
9.8 MB in total. It is now off and kept as an optional gate for users who explicitly want it;
what really prevents degeneration is [`RenderCacheSettings::min_entry_kb`] (the byte lower
bound).

### `RenderCacheSettings::min_entry_kb`

Entries smaller than this are not persisted (KB; 0 = unlimited, factory 4 KB). Bytes are the
right variable for admission: it maps directly to "is this product worth a file". 4 KB is
about 10 ms of 48 kHz stereo f32 and only blocks degenerate entries such as empty or
single-frame ones.

### `RenderCacheSettings::export_reuse_enabled`

When off, export always renders by itself (as before reuse was introduced). It is a setting
and not only an environment variable so users can compare "reuse / re-render" products in the
management panel and roll back with one click.

### `RenderCacheSettings::policy_version`

Admission policy version (a migration marker, not user-facing). `0` (default) = a config
shipped in the era of the "0.5 s duration lower bound". After the upgrade to byte-based
admission, `AppConfig::migrated` resets a `min_clip_secs` that **exactly equals the old
default** to 0 and sets this field to 2, so the 0.5 in existing users' `app_config.json` does
not lock the hit rate forever. The version is persisted with `save_ui_settings`: even if the
user later sets the duration back to 0.5 explicitly, it is not reset again (migration only
recognizes configs that still hold the old default).

### `default_render_cache_write_mode`

Factory default is "write only when the project is saved" (`manual`).

Why not `immediate`: render products are tens to hundreds of MB, and "write on render
completion" turns every audition or fine-tune into a large file write although the user has
not asked to keep anything, only to tune. Tying the write to the explicit intent of "save the
project" matches the cost the user expects; people who want earlier archiving can set
`immediate` explicitly.

Only the factory default changes: users with an explicit value in `app_config.json` are not
affected. The frontend `DEFAULT_RENDER_CACHE_SETTINGS` MUST stay consistent with this function
(the factory value exists twice because the frontend must show settings before the backend
answers).

### `RenderCacheSettings::migrate_admission_policy`

Idempotent; only called at the **config read boundary** (see `AppConfig::migrated`). After the
factory default changed from "0.5 s duration lower bound" to "4 KB byte lower bound", existing
users' `app_config.json` still says `minClipSecs: 0.5` (the old default serialized, not a user
choice). Without migration their hit rate would stay at the old behaviour forever.

Only configs that **exactly equal the old default** are reset: users who deliberately set
another value are unaffected, and the direction is safe too: it only makes more clips
persisted and never produces wrong audio.

Must not go into `normalized()`: that is a value-clamping function run on every read and
write, and putting it there would repeatedly clear a user's later explicit choice of 0.5. This
migration only looks at the version number and takes effect once. The byte lower bound needs
no migration: an old config simply lacks the field and serde's
`default = "default_render_cache_min_entry_kb"` fills the factory value (resetting on 0 here
would overwrite an explicit user setting of 0 = no lower bound).
