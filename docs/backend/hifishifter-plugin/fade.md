# fade.rs

Source: `backend/hifishifter-plugin/src/fade.rs`

HiFiShifter's own fade shapes. Length stays managed by the REAPER item; audio is handled only at
edges that ARA explicitly delegates.

## `FadeStyle::validate`

Curvature and preset are validated by the kernel's definitions; arbitrary NaN or unknown large
values are never stored into the host component state.

Why the shape uses `is_supported_fade_shape` and not `0.0..7.0`: the range check accepts `6.5`,
while `resolve_shape` silently degrades values such as `0.5` / `3.7` to linear, so a value could be
stored and read back as something else. The check is aligned word for word with the kernel curve
family: integer `0..=6`, or the official fractional variants whose base is `1` / `5` / `6`
(for example `1.5` / `6.9`).

This differs deliberately from the write-back path: `host_edit::validate_fade_axes` uses
`host_fade_preset_axes`, which only accepts shapes that map to a preset, so `6.5` is rejected at
write-back. What is stored here is a member of the curve family: storable does not mean every host
can write it.
