# take_geometry.rs

Source: `backend/hifishifter-kernel/src/take_geometry.rs`

The single resolver from REAPER take geometry to the kernel Clip source window.

## Why it exists (a real incident)

Two frontends have to answer the same question: "which part of the source media does this take
actually consume?"

- the standalone app reads SOFFS / LENGTH / PLAYRATE / SOURCE SECTION from the .rpp text;
- the ARA plugin reads D_STARTOFFS / D_LENGTH / D_PLAYRATE from the live host API.

Each side used to have its own copy: the app's had been polished against real measurements, the
plugin's was an approximation "assembled from symptoms". As a result **the same project sounded
different in the two frontends**; a user reported "for a reversed take, the Offset logic is wrong,
the direction is exactly opposite to REAPER".

Now there is only this one copy: each side packs the host readings into a `TakeGeometry` and calls
`TakeGeometry::forward_source_window`, so the results are necessarily identical.

## `SOURCE SECTION` `MODE` is a set of bits (measured on a real host, REAPER 7.85)

For the same section `STARTPOS 5 / LENGTH 3`, `PCM_Source_GetSectionInfo` reports the following
under the four `MODE` values:

| MODE | offset | length | reverse | meaning |
|------|--------|--------|---------|---------|
| 0 | 5 | 3 | false | forward section |
| 1 | 0 | full media length | false | section bounds invalid (whole media) |
| 2 | 5 | 3 | true | reverse section |
| 3 | 0 | full media length | true | whole media + reverse |

The host's own `Item properties: Toggle take reverse` writes **`MODE 3`** +
`SOFFS = D - forward window end` (`LENGTH` holds the forward span, `STARTPOS` is 0). Therefore
**`MODE > 0` does not mean "reversed"**: `MODE 1` is a forward whole-media section. The early
implementation decided the direction by `> 0` and wrote reverse as `MODE 1`, which was wrong on
both sides: reading treated "whole media forward" as reversed, and what it wrote read back in
REAPER as forward (so the plugin's "write -> read -> compare" always failed).

## Coordinate convention (the source of all confusion, pinned down first)

The kernel's reverse consumption model (`state::model::clip_playback_window_sec`) is:

- forward: `win = [source_start, source_start + length * rate)`
- reversed: `win = [source_end - length * rate, source_end)`

That is, the kernel only knows one **forward** window and, when reversed, reads backwards from its
**end**. The SOFFS reported by the host on a reversed take is a **mirrored** quantity
(D_STARTOFFS = media length - forward start - span; see the module fixture: media 2.0 s, forward
window [0.25, 1.25] => D_STARTOFFS = 0.75). The job of this module is therefore **to flip the
mirror back to forward** and produce the window the kernel needs.

## Coordinate domains: two types, one entry point

The mirrored quantity and the forward window are both f64. If both are written as bare f64,
sooner or later someone will use one as the other, which shifts the whole content by
`2*soffs - D` seconds and "looks like only a small offset". Hence:

- `ForwardWindow` is only produced by this module;
- `MirroredOffset` is only produced by `host_start_offset` (the inverse of reading);
- neither implements Deref; to get a value you must call `.start()` / `.end()` / `.value()`
  explicitly.

## `SECTION_MODE_WHOLE_SOURCE`

The reading evidence is in the table above (under `MODE 1/3`: `offset=0`,
`length=full media length`).

## `section_from_rpp`

Why `None` is returned when `MODE` has the whole-media bit: the host ignores `STARTPOS` /
`LENGTH` (it reports the whole media). Using these two fields as section bounds would shrink the
mirror axis from "total media length D" to "section length", shifting a reversed take as a whole
by `2*soffs - D` while waveform, duration and fades all look normal, which is extremely hard to
attribute. `MODE 0/2` (real sections) keep their bounds as before.

## `ForwardWindow`

Why a newtype: the same geometry is in the **mirrored domain** (`D - forward end`) on the host
side and in the **forward domain** on the kernel side. Both are f64, so naming alone cannot tell
them apart, and using a mirrored value as a forward value shifts the whole content by
`2*soffs - D` seconds: both silence and wrong pitch have occurred (see above).

## `MirroredOffset`

Why also a newtype: it is the mirror of `ForwardWindow` and only appears when writing to the host.
A separate type makes "this code is handling a mirrored quantity" visible in signatures.

## `TakeGeometry`

Why plain data instead of references to host structures: the host types on the two sides are
entirely different (RPP `ReaperTake` versus the plugin's live getters), but both can be broken
down into these f64 values.

### `play_rate_signed`

The sign is preserved because the app uses `play_rate < 0` as **one of two sources** of reverse.
The plugin used to apply `.abs()` and honored only the direction bit, so takes that express
reverse purely through a negative rate were silently rendered forward.

### `reversed`

Why three states: REAPER's "Toggle take reverse" is "positive PLAYRATE + SECTION `MODE 3`" (whole
media + reverse), and the **only** source of direction is that direction bit. When it could not be
read, the old implementation treated it as forward, but "cannot be read" and "really forward" are
two completely different things: the former renders a reversed segment as forward (direction
exactly opposite to REAPER, offset off by `2*soffs + consumed - D`), the latter is normal.

`None` = unreadable. Then `TakeGeometry::forward_source_window` returns `None` (the caller keeps
the host mirrored coordinates and leaves a reading), and rendering silently as forward is **not
allowed**.

### `reversed_from_host`

Why both sources are needed: REAPER has two ways to express reverse and which one is used depends
on what the user did ("Toggle take reverse" creates a SECTION, changing the rate by hand does
not). Looking at only one misses the other half.

Why test the bit and not `> 0`: see the table above. `MODE 1` is a **forward** whole-media
section, and `> 0` would read it as reversed. Only testing bit 1 agrees with the host.

### `source_anchor`

Entry anchor (source seconds): the window **start** when forward, the window **end** when
reversed.

Why it returns `Option`: the anchor of a reversed take is `axis - soffs`, which has no value when
the axis is unknown. The old implementation then "fell back to the raw reading", which disguises
"don't know" as "know": the mirrored quantity is used as the forward start and the whole content
is offset by `2*soffs - D` (F-4 fixture: D=2, soffs=0.75 => `[0, 0.75]`, the correct result is
`[0.25, 1.25]`). Better to give no window than a wrong one.

Direction unreadable => no anchor: "not knowing whether it is reversed" and "really forward" must
be kept apart; the right handling of the former is "keep the host mirrored coordinates + leave a
reading", not solving as forward.

Why the compatibility rule holds for forward takes only. The rule says "SOFFS may also be an
absolute source coordinate; take the interpretation that can consume a longer span". For forward
takes this is a **constant choice**: when the SECTION start is > 0, `max - alt > max - (section +
soffs)` always holds, so it always picks `alt`: predictable, testable, and existing projects rely
on it. For reversed takes the same criterion becomes a **data-dependent flip** at `soffs > max/2`:
the same take changes interpretation as soon as its offset crosses the midpoint of the range. But
the SOFFS of a reversed take is a **mirrored quantity** (see the measured fixture above) and has
exactly one correct interpretation, `max_bound - soffs`; letting "the longer span" decide which
interpretation to use hands the right to interpret to the number being interpreted. When the host
splits a take, the right half's offset happens to cross the midpoint, which is exactly the
mechanism of "the right segment's offset is completely wrong after a split".

### `forward_source_window`

This is the only window handed to the kernel: when reversed the kernel uses its end to read
backwards, **do not flip again**.

Why it returns `Option`: three kinds of "don't know" must be visible to the caller instead of
turning into a legal-looking window: (1) the direction bit cannot be read; (2) reversed but no
mirror axis; (3) degenerate geometry (NaN / negative length). The right handling when the caller
gets `None` is to **keep the host mirrored coordinates and leave a reading**, not to render.

### `loop_period_sec`

Why the period is not "the window span": REAPER's loop source takes the modulus over the
**playable range**: for a take that has a SOURCE SECTION, crossing the section end returns to the
section start, not to the file head. If the kernel wraps by the total media length, the phase of
every cycle differs from the host by `section.start`: audible but invisible (the waveform is one
piece, so the phase cannot be seen).

`None` = neither is known. The caller then keeps the historical behavior (wrapping by the length
of the materialized PCM) and should leave a reading: **unknown** and "not looping" are two
different things.

## `take_axis_sec`

The **mirror axis** (seconds) of a reversed take, the single source for both read and write sides.

Why there must be only one source: the mirror relation is `soffs = axis - forward end`. If reading
uses one axis and writing another, every edit drifts by `delta axis`. There are three candidates
for the axis, with different priorities:

1. **SECTION end** (`offset + length` of `PCM_Source_GetSectionInfo`): the host itself says "this
   section ends here", the strongest evidence;
2. **ARA source duration** (`AudioSource.durationSeconds`): independent of authorization, available
   at the mapping stage;
3. **decoded duration** (local file): a slightly different container header changes it by a few
   milliseconds.

Take `min(1, 2|3)`: when the host sets the section in the middle of the media, the addressable
upper bound is the section end; otherwise it is the full media length. If none exists => `None`
(**do not guess**).

Why `soffs` is not taken here: the axis is a property of the **media**, `soffs` is a **host
reading**. If the axis depended on the number being interpreted, that number could no longer be
validated with it, and round-trip self-validation is now this module's only means of real-host
evidence.

Why ARA takes priority over decoded duration: the difference between the two is usually just one
container header (a few milliseconds), but the ARA number is a reading **shared** by host and
plugin, whereas the decoded duration is a fact about the local file. Writing back with the former
makes the host's read-back bit-identical, which is exactly what the round-trip invariant relies
on.

## `roundtrip_residual`

The residual of **read -> write -> read**: the forward window is folded back into a host reading
by `axis` and subtracted from the `soffs` the host originally gave.

Why this is an invariant and not a test: the mirror convention (`soffs = axis - forward end` or
`soffs = forward start`) belongs to the **host**, and nothing in the repository can prove which
one REAPER uses. Turning "the window read out and written back must return to the original value"
into a one-line runtime reading lets real-host logs answer this directly: residual 0 => the
convention is right; a residual like `2*soffs - axis` => the convention is reversed.

## `split_child_window`

Why derive from here instead of re-reading the host: the parent window is **the part that was
really audible before the split**, and the child must partition it: that is the definition of a
split, independent of how the host fills D_STARTOFFS. The standalone app's split
(`state::model::split_clip_take_window`) uses this very formula; host readings only serve as
validation.

## `host_start_offset`

The **inverse** of `TakeGeometry::forward_source_window`: when writing back to the host the value
must be flipped back to the mirrored domain, otherwise a reversed take would be shifted as a
whole by media length - forward end. `axis_sec` is the mirror axis, from the same source as the
read side (min(section end, media length)). When the axis is unavailable (unknown media duration
and no SECTION) it returns `None`: better not to write than to write a wrong start.
