# interchange::reaper::parser

Source: `backend/hifishifter-kernel/src/interchange/reaper/parser.rs` (children: `parser/model.rs`, `parser/write.rs`)

Parses the REAPER RPP text format (project files and clipboard data) into intermediate data
structures consumed by `reaper_import` and written back by `reaper_export`.

## `ReaperItem::has_loop_token`

REAPER-saved ITEMs almost always carry a `LOOP` line. When it is missing (very old versions or
third-party generators) the importer uses the "enable loop for new audio blocks" setting as the
default instead of hard-coding false.

## `ReaperItem::active_take_envelopes`

Uses the same selection rule as `active_take()`: the importer's "only the active take's
envelopes" (including item-level envelopes = default take envelopes) all go through this
accessor, removing the old mismatch between the parser's promotion rule and the importer's
active take decision.

## `ReaperTake::envelopes`

REAPER semantics: an ITEM-level envelope block belongs to the default take, an envelope inside a
TAKE block belongs to that take. The old implementation promoted "the active take's envelopes"
into `item.envelopes`, mixing default-take and explicit-take envelopes (and without SEL the
promotion rule conflicted with the importer's active take decision). Envelopes are now always
stored on the take they belong to, and the importer picks the active take's.

## `ReaperSource::section_mode`

The `MODE` value of a REAPER SECTION SOURCE is a **bit field**, not "bigger means more
reversed". Real-device readings (REAPER 7.85): bit 0 = section bounds invalid (the whole media
is used), bit 1 = reverse. `MODE 1` is a **forward** whole-media section
(`PCM_Source_GetSectionInfo` reports reverse=false); `MODE 3` is what the host's `Toggle take
reverse` writes. To judge the direction use
`hifishifter_kernel::take_geometry::section_mode_reversed`.

## `stretch_segments_full_cover`

Expands REAPER stretch markers into segment source mappings covering the whole item window.

Stretch markers are a property of the REAPER Take: they anchor a piecewise linear mapping
"take media time to source media position" and **exist before the Item is cut**. Hence:

- All markers (inside the item window or not) are mapping anchors and must not be dropped or
  clamped because of the window cut. If the last marker lies beyond the item end the rate of its
  segment still governs the item tail; if the window start precedes the first marker, the
  segment through the existing anchors decides it.
- A marker's `offset` is take media time (item time x playrate, the item start is the origin);
  `position` is the absolute position in that take's source coordinate system (monotonically
  increasing with u). For a reversed take REAPER pre-flips this coordinate system to
  "media length - original position" (measured on SM_Test_2: the mirror axis is the full media
  file length, not the SECTION length); with `reversed` the function mirrors each segment's
  source window back to original media coordinates using `media_length_sec`.
- The implicit anchor at the item start is (0, SOFFS), inserted only when the first marker's
  offset > 0; when markers with offset <= 0 exist the window start is decided by the segment
  through them (REAPER's cut/reverse shifts markers in step, the two expressions agree).
- After the last anchor and before the window end the base rate (slope 1) is extrapolated.

`velocity_*` is the source consumption slope of the segment (delta source / delta take media,
always positive); the rate change coefficient at the segment start anchor is expanded into a
linear rate ramp inside the segment (REAPER already negated that coefficient for a reversed
take, so applying it directly gives the ramp direction in original coordinates). Anchors outside
the window only take part in the geometry and produce no extra segments. When there are no
markers, the item length is not positive, or a reversed take lacks the media duration (the
coordinate system cannot be mirrored), an empty table is returned and the caller falls back to
the single clip path.

## `ReaperEnvelope::def_shape`

`DEFSHAPE <shape> <pitchEnvRange> <snap>` original values (kept when parsing, written back on
export). For a take pitch envelope (PITCHENV), field 2 is the display range (default -1 =
follow the global preference, typically +-3 semitones); on export a larger range is written
according to the envelope's real maximum offset, avoiding REAPER display clipping.

## `parse_tempo_env_time_signature`

REAPER encodes the time signature as `denom_base * 1000 + (num_base + num - 1)`:

- denominator base values: 65 = whole note (1), 131 = half note (2), 262 = quarter (4),
  524 = eighth (8), 1048 = 16th (16), 2097 = 32nd (32), 4194 = 64th (64), 8388 = 128th (128);
- numerator base values per denominator: 537 / 73 / 145 / 289 / 577 / 153 / 305 / 609.

See the REAPER wiki page `RPR_GetSetEnvelopeState`.

## Take envelope u domain (the single conversion point)

`u` = **playback time x |PLAYRATE|**, with `u = 0` at the take's **entry point** (not the start
of the media file).

Measured on a real device (REAPER 7.85, 2026-11-17); the criterion is the pitch back-computed
per window from the rendering:

- Writing `u = 2.0 / 2.5` on a take with `SOFFS 2` renders a constant 440 Hz (the points fall
  outside the clip); rewriting the same geometry as `u = 0 / 0.5` immediately gives a +12
  semitone ramp. **SOFFS does not enter the coordinate.**
- With `SECTION STARTPOS 3 LENGTH 3` + `SOFFS 1`, writing `u = 0.5 / 1.0` puts the ramp in
  playback 0.5-1.0 s. **STARTPOS does not enter the coordinate.**
- On a reversed take (`MODE 3`/`MODE 2`) writing mirrored media time has no effect; writing
  `u = 0.25 / 0.75` gives the ramp at playback 0.25-0.75 s. **Direction does not enter the
  coordinate** (u follows playback order).
- After changing `SOFFS` or toggling reverse in the host, the `PT` times in the chunk do not
  change by a single character.

So the exporter must not add `SOFFS` or mirror for reverse, and the importer samples at the
`PT` values as is. The only unmeasured case is the piecewise mapping under non-linear stretch
markers, and the write-back path rejects takes with stretch markers. If a later measurement
overturns this conclusion, only these two functions need to change.

## `take_env_u_to_item_time`

The inverse of the "single conversion point" specified by the design document (the importer
samples per frame t to u, so there is currently no direct caller). It is kept so that if the u
domain conclusion is overturned by a REAPER measurement, the whole u/t flip is changed here
only.

## `push_lossy_line`

An RPP's structural lines are ASCII, while media paths / NAME fields may come from third-party
generators in non-UTF-8 encodings (latin1 and the like): dropping the whole line would leave an
item without a source to import; replacing decoding only affects display text and never breaks
the block structure.

## Token parsing

Non-finite values ("inf" / "NaN" / "-inf") are rejected: a malformed RPP carrying inf/NaN in
POSITION/LENGTH/SOFFS would silently pollute downstream geometry (cache keys, wrap-around math,
serialization round trips), so they all fall back to 0.0.

## FADEIN / FADEOUT

REAPER's fade array carries both a "manual fade length" and an "auto crossfade length":

- index 1: the manual fade length (always present, the user's persistently saved value);
- index 2: the auto crossfade length (meaningful only when the auto mark is on, usually the
  overlap with the neighbouring item);
- the third-from-last parameter (0-based index `len-3`) = 1 means the auto crossfade is in
  effect (see `reaper_fade_is_auto`).

`parse_fade_array` no longer overwrites the "effective length" into index 1 (the old
implementation lost the manual length that way). Use `reaper_fade_manual_length_sec`,
`reaper_fade_auto_length_sec` and `reaper_fade_effective_length_sec` instead.

`reaper_fade_is_auto`: REAPER writes the mark in the third-from-last parameter (same selector as
`parse_fade_array`): 1 means the fade was generated automatically by REAPER and tracks the
overlap with the neighbouring item (for example an auto crossfade made by dragging an overlap),
and its real length sits in the third parameter (index 2); 0 is an ordinary manual fade (length
in the second parameter, index 1).

`reaper_fade_manual_length_sec`: index 1 always holds the user's manual/persistent fade length;
it is kept even while an auto crossfade is active so it can be restored after the auto fade is
removed. `reaper_fade_auto_length_sec`: 0 for a non-auto fade; for an auto fade index 2 is
usually the overlap between this item and the neighbour. `reaper_fade_effective_length_sec`:
consistent with the app model: the auto length when the auto crossfade is active (> 0),
otherwise the manual length; used for existence checks (take vs item priority, volume envelope
fallback, ...).

`reaper_fade_shape_dir`: index 0 = shape (float; integers 0..6 are the standard seven presets,
fractional variants such as 1.1 / 5.1 are an extended encoding confirmed by an official
developer post: 1.1 = internal shape 7 (equal power), 5.1 = internal shape 6 (sharp S curve)),
passed through unchanged; index 1 = manual length, index 2 = auto crossfade length; index 3 =
shape mirror value (written in step with index 0, for example `FADEIN 5.1 ... 0 5.1 ...`),
used on parsing only as a fallback when index 0 is missing; third from last = auto crossfade
selector; index 5 = curvature `D_FADEINDIR` in [-1, 1] (0.25 for the fade in and 0.35 for the
fade out in the user's sample project fall in this slot); index 6 = second curvature parameter
`D_FADEINDIR2` (semantics undocumented, not consumed).

## `ReaperItem` conversion

- Take layout of the line form (no `<TAKE>` sub-block): each take's envelope blocks are direct
  children of the ITEM just like its SOURCE block, and ownership is decided by document order:
  the SOURCE opens that take's envelope context (REAPER always writes take scalar lines, then
  SOURCE, then envelope blocks; an empty take also has `<SOURCE EMPTY>`). Envelopes before the
  first SOURCE belong to the default take.
- An ITEM-level envelope block = the default take's envelope (REAPER semantics; the item-level
  PITCHENV of `pitch_test.rpp` is this form). It is no longer promoted into an item-level mix;
  the active take decision is done by the importer.
- On write: take envelopes follow SOURCE (REAPER canonical block order, same shape as
  `pitch_test.rpp`); the native REAPER clipboard is dual time base: `POSITION <sec> <qn>` /
  `LENGTH <sec> <qn>` (QN by tempo map integral; sample `ClipboardData/20260908-025849`); the
  default take (owner of the ITEM-level envelopes) goes first, then each explicit TAKE block,
  and each take's envelopes are written after its SOURCE by `push_reaper_take`.
- Clipboard entry data: ENVSEG track envelope segments (the native form in which REAPER carries
  the track envelopes above an item when copying it; see the REAPERMedia sample).
