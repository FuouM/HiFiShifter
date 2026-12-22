# config/settings/channel_import.rs

Source: `backend/hifishifter-kernel/src/config/settings/channel_import.rs`

## `ChannelImportPolicy`

Policy for channel handling at media import (persisted as `ui.channelImportPolicy` in
`app_config.json`).

Background: a true-stereo source makes the whole processor chain run twice per channel during
rendering, doubling the time. A lot of "vocal" material is really mono content mixed into two
channels (both channels sample-by-sample identical); folded to mono it sounds the same and
costs half the time.

**Scope is only new takes with "no channel authority"**: media import, `add_clip`,
VocalShifter import, and take upgrade of v4 and older projects. REAPER import/export carries
`CHANMODE` and never goes through this policy (see the module notes of
`import::channel_policy`).

### `ChannelImportPolicy::tolerance`

Per-sample absolute difference tolerance (covers the quantization noise of lossy encoding),
normalized to `[0, 1]` (0 = identical sample by sample, 1 = full scale, shown as a percentage
0 to 100% in the UI).

Default 1e-2 (1%, about -40 dBFS): after decoding, lossy encoding (especially the M/S
quantization residue of mp3 joint stereo) already carries differences of that order between
left and right, and a tolerance that is too strict classifies a lot of material whose content
is actually identical as true stereo (missed folding). The decision is "any sample exceeding
it means true stereo", so a looser value only folds material that is **almost mono** (a
difference below -40 dB has no audible panning anyway) and never folds true stereo wrongly,
whose differences are several orders of magnitude larger.

### `ChannelImportPolicy::mono_target_mode`

Conversion target: 2 = mix to mono (default) / 3 = left only / 4 = right only. For fake stereo
L == R, so `(L+R)/2 == L == R` is equivalent sample by sample; the default is 2 because the
semantics are more honest and, for **within-tolerance** near-fake stereo, mixing is more
faithful than discarding a channel (the quantization noise of the two channels partly cancels).

### `ChannelImportPolicy::tolerance_version`

Migration marker for the tolerance default (not user-facing). `0` (default) = a config shipped
in the era of "tolerance 0.1%". After decoding, lossy encoding (especially mp3 joint stereo M/S
residue) already carries differences of about 1% between left and right, and 0.1% classifies a
lot of material whose content is actually identical as true stereo (missed folding). The read
boundary raises a tolerance that **exactly equals the old default** to the new default, so the
`0.001` in existing `app_config.json` files does not lock the miss forever.

The version is persisted with saving (deep merge in `DEEP_MERGE_KEYS` preserves it): even if
the user later sets the tolerance back to 0.1% explicitly, it is not reset again, because
migration only recognizes configs that still hold the old default.

### `default_detect_tolerance`

Single source of truth: the detection module defines the default tolerance and the policy
layer only references it, to avoid two places each keeping a literal that drifts silently
(which already happened once for the "non-finite fallback").

### `ChannelImportPolicy::normalized`

The tolerance is full scale = 1: 1% (default) blocks codec quantization noise and the upper
bound goes to 100% (= any difference counts as "fake stereo"), whose semantics are left to the
user. The migration marker is not "value clamping": it passes through unchanged, because
erasing it on every read and write would make the migration below re-decide again and a user's
explicit return to the old value could never stick.

### `ChannelImportPolicy::migrate_tolerance`

Idempotent; only called at the **config read boundary** (see `AppConfig::migrated`). After the
factory default rose from 0.1% (`1e-3`) to 1% (`1e-2`), existing users' `app_config.json`
still says `"tolerance": 0.001`, the old default serialized, not a user choice. Without
migration their misses would stay at the old behaviour forever (the left/right residue of lossy
encoding often reaches 1%, which 0.1% classifies as true stereo).

Only configs that **exactly equal the old default** are raised: users who deliberately set
another value are unaffected, and the direction is safe: it only folds more "almost mono"
material and never folds true stereo wrongly (whose differences are several orders of
magnitude above 1%).

Must not go into `normalized()`: that is the per-read/write clamping function, and putting it
there would repeatedly clear a user's later explicit return to 0.1%. This migration only
looks at the version number and takes effect once.

### `ChannelImportPolicy::for_explicit_scan`

Detection parameters for the **explicit** scan command (context menu "scan fake stereo and
convert"). `mode` is the **automatic** import policy: `off` = no automatic conversion,
`alwaysMono` = fold everything. The explicit command can use neither directly: `off` would
silently turn the command into a no-op (the user clicks and nothing happens), and `alwaysMono`
would fold **true stereo** indiscriminately, a destructive power a command called "scan fake
stereo" must not have.

So explicit commands always run with **detection** semantics, only reusing the user's tuned
window / tolerance / target mode; unconditional folding belongs to the "mix to mono" item of
the channel mode submenu.

### `ChannelImportPolicy::detect_options`

Parameters the decision module needs. The container decoding budget uses the **background
scan** flavour (`crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC`); an import path that
wants lower synchronous latency narrows it with `DetectOptions::with_container_budget_sec`.
The budget is part of the policy signature, so a conclusion from a short budget does not
displace one from a long budget.
