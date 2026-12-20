# interchange::reaper::import

Source: `backend/hifishifter-kernel/src/interchange/reaper/import.rs` (children: `import/items.rs`, `import/envelopes.rs`, `import/midi.rs`)

Converts REAPER project (`.rpp`) and clipboard data parsed by `reaper_parser` into a
HiFiShifter `TimelineState`.

## `convert_volume`

REAPER volume is a linear multiplier (0.5 = -6 dB, 1.0 = 0 dB, 2.0 = +6 dB). Item trim times
take volume reaches **+24 dB (16x)**, and the HiFiShifter gain range
(`hifishifter_kernel::gain`) was set to exactly that limit, so items above +12 dB now import
faithfully. The upper bound here used to be 4.0 (+12 dB), contradicting the comment above it,
and every REAPER item above +12 dB was silently reduced by 12 dB on import. REAPER expresses
**phase inversion** with a negative take volume, which HiFiShifter has no concept of: the
absolute value is taken to keep loudness (existing semantics, unchanged).

## Fade shape conversion

History: the old implementation mapped the shape number to an internal named curve enum
("sine" / "exponential" / ...). Since v4 a Clip stores REAPER's shape/curvature values
directly, with no named-enum detour.

## `effective_item_fades`

Computes the item's fade in/out as "manual fade length" and "auto crossfade length".
Returns `(manual_fade_in_sec, manual_fade_out_sec, auto_fade_in_sec, auto_fade_out_sec)`.

REAPER's FADEIN/FADEOUT carry two lengths (see the `reaper_parser` notes): index 1 = manual
length (set by the user, kept permanently); index 2 = auto crossfade length (only when the
auto mark is on, usually the overlap with the neighbouring item). They are parsed separately:
manual goes to `fade_in_sec / fade_out_sec`, auto to `auto_fade_in_sec / auto_fade_out_sec`,
so when a clip is split (auto crossfade drops to zero) REAPER's original manual length is
restored correctly. The take volume envelope (VOLENV) is no longer used to "derive fades": it
is imported as a real track volume parameter line (the edge ramp is the curve value). The old
env-to-fade heuristic compensated for a time when envelopes were unsupported and was removed;
fades come only from the FADEIN/FADEOUT lines. Existence of a fade and the choice of source
(take first, then item) follow the "effective length" (auto length when the auto crossfade is
active, else manual).

## `take_geometry`

Builds the **shared** take geometry input from a parsed RPP take. It only adapts and does not
compute windows: the window solution (including the mirror restoration of reverse) is math that
the app and the ARA plugin **must reproduce bit for bit**, now centralised in
`hifishifter_kernel::take_geometry`. Both sides used to carry their own copy, and the plugin's
approximation made the same project sound different in the two frontends (user report:
"reversed Take, its Offset logic is wrong, direction opposite to REAPER"). Here the host types
are only split into plain data so the kernel stays free of host dependencies.

- Judging by MODE bits: `MODE 1/3` is "the whole media" (the host ignores STARTPOS/LENGTH);
  treating those two fields as section bounds would shrink the mirror axis from D to the
  section length and shift a reversed take by `2 x soffs - D` (reading table in the module
  docs of `take_geometry`).
- The sign of `play_rate` is kept because the app uses `play_rate < 0` as one source of reverse.
- The direction is `Some`: the app's direction criterion is `play_rate < 0 ||
  section_mode_reversed` (the **bits** of `MODE`, not `> 0`), both readable from the `.rpp`,
  so this side always **knows** the direction.
- Volume layout is decided by "default take vs explicit take" (not by length heuristics):
  default take (ITEM `VOLPAN`) `<item trim> <pan> <take volume> <pan law>`; explicit take
  (`TAKEVOLPAN`) `<pan> <take volume> <pan law>`, volume = `[1]`. Volume may legally be 0
  (mute), negative (inverted) or above 1 (boost); only non-finite values are excluded.

## `item_trim_gain`

The item-level **trim** (`VOLPAN[0]`, REAPER's item gain / `D_VOL`). Why separate from take
volume: users turn the **item** gain knob on the REAPER timeline, and take gain is another
knob. Multiplying both into `ClipTake.gain` made export guess one layer, so the gain turned in
HiFiShifter landed on the take when it returned to REAPER.

REAPER's audible gain = item trim (`VOLPAN[0]`, item level) x take volume (`VOLPAN[2]` /
`TAKEVOLPAN[1]`). Taking only the take volume would lose the volume the user set on the item
volume handle (REAPER writes it into trim). `take_volume_overridden`: the take has an active
VOLENV; under REAPER's absolute-envelope semantics the envelope replaces the take volume knob
(item trim is unaffected), so the knob is neutralised to 1.0 and the envelope itself is
promoted to the track volume curve, avoiding double application. The take-volume function
returns **only the take volume**; item trim goes separately into `Clip::clip_gain` through
`item_trim_gain`. Some multi-take REAPER projects write `TAKEVOLPAN` of a non-main take as 0
while the audible volume is inherited from the main take; the fallback applies only to
"explicit takes".

## `build_audio_clip_take`

Converts one REAPER audio Take into a `ClipTake`. Even when the source file is missing or
unsupported a Take with its path is returned (rendered as silence when switched to, and listed
in `missing_files`), so REAPER's take count and order are kept.

- The source window comes from the shared solver (including mirror restoration of reverse).
  There is **no longer a "zero length fallback"**: that fallback computed bit-identical results
  to the main path (the reverse branch formula is the same; the forward branch only clamps the
  upper bound once more, and in degenerate cases it never exceeded it), so it was dead code.
  Degeneration only happens when the host reports an out-of-range mirror reading or a forward
  Loop anchor is clamped to the section end; see the boundary tests in
  `hifishifter_kernel::take_geometry`.
- `None` is legal input, not a broken invariant: the media duration of a reverse take is
  **not always available** (missing source / header parse failure only records skipped_files
  and carries on, leaving duration_sec `None`), so the mirror axis (max_bound) does not exist
  and the reverse anchor cannot be solved. An earlier `expect` here made one such import end
  the whole command in a panic (guard_command caught it so the process survived, but the whole
  project import failed). It now degrades by the kernel contract: **keep the host mirror
  coordinates and leave a reading**: the window falls back to `[SOFFS, SOFFS + consumed]` (the
  same shape as the kernel's internal degradation for forward takes with unknown duration), the
  reversed reading is kept as is, and no mirror axis is invented. An item length of NaN or other
  degenerate input cannot give even this window: treated as "no content" (the take renders as
  silence). `0..0` always forms a window, so the `expect` only carries "logically unreachable".
- REAPER's `CHANMODE` is an authoritative field of the material, not our inference: it is
  sealed as "user decision" so the automatic channel scan never rewrites it (see the effect
  boundary table in `channel_policy`). The imported original mode is recorded to make the seal
  credible.

## `import_rpp`

`as_pitch_source` decides whether MIDI items of the project **become pitch sources** (reference
lines for audio, overriding the pitch curve). Why a post-hoc rewrite instead of passing the
parameter all the way down: the source is only a field on `MidiTakeData`, the conversion is
identical in both cases, and pushing a parameter through 6 private functions would make every
call site pass a value it does not care about. The helper that sets/clears the source also
refreshes the legacy mirror: `midi_note_data` only makes sense for takes "as source" and must be
cleared when the source is cancelled (same semantics as
`ClipTake::sync_legacy_midi_mirror`), or the frontend's compatibility read would see a clip
"that is not a source yet carries pitch-reference notes".

## Clipboard import

- Pasted new-track mapping: `order` may be sparse and cannot be assumed equal to the track
  count (the caller passes `max(next_track_order, existing max order + 1)`), otherwise newly
  created tracks might be inserted in the middle of the display sequence rather than expanding
  "below".
- The smallest item position is used to offset to the playhead (empty item set gives INFINITY,
  not countable, offset 0; `f64::MAX` must not be used as a fallback, it would compute a garbage
  offset of about -1.8e308 and drop the envelope segments altogether).
- ENVSEG segments (track envelopes carried by an item clipboard): when REAPER copies an item
  it writes the track envelope covering its span as `<ENVSEG <TYPE>` + `SEG_RANGE` segments;
  coordinates are segment-relative (project position = `seg_range[0]` + PT). Blocks with a
  `SEG_RANGE` are segments; bare ENVSEG / plain type blocks without one are read as absolute
  project seconds.
- VOLENV2 of an ENVSEG segment is absolute while HiFiShifter curves are relative to the track
  fader, so a relativising division is applied (take promotion curves are already relative in
  `process_item` and do not pass here).
- Native REAPER semantics (sample `ClipboardData/20260908-025849`): `SEG_RANGE` = [start s,
  end s, start QN, end QN] (the second field is the **end**, not a length) and PT is in
  **project-absolute seconds**. M2 (main path, native form): `seg_start > 0` and all points
  `>= seg_start` mean absolute project seconds, relativised by shifting `seg_start` (the
  segment moves together with the items by `time_offset`). M1 (fallback, old/third-party form):
  points `< seg_start` mean segment-relative time with segment start = `seg_range[0]`.
  `SEG_RANGE[1]`: `> seg_start` means end (native), `<= seg_start` means length (old form
  fallback); missing falls back to the point span. Without `SEG_RANGE`: absolute project
  seconds plus the cursor alignment offset.

## Track hierarchy

Depth from ISBUS: `L[0] = 0`, `L[i] = max(0, L[i-1] + isbus[i-1][1])`, where `isbus[i][1]` is
the second ISBUS number of track i. Parent assignment uses a stack: for depth D pop entries
with depth >= D; the stack top is the parent (depth D-1).

## Tempo map

TEMPO line + TEMPOENVEX envelope to the HiFiShifter tempo map:

- point positions are seconds (time anchored, as stored by REAPER);
- linear ramp segments (shape = 0) are sampled into several step points, approximately keeping
  beats;
- the time signature comes from the TEMPO line (initial) and the 4th envelope point value
  (packed with slowcurv);
- REAPER has no project key concept, so all scales are "follow project scale" (`None`);
- `Some` is returned only when there is a real change after 0.

## Project conversion

- Track envelope pre-check: under REAPER's absolute envelope semantics an active VOLENV2 replaces
  the track fader and PANENV2 the pan knob (the static pan constant curve is suppressed). With
  VOLENV2 active the fader is replaced by the envelope, `Track.volume` is neutralised to 1.0 and
  the whole envelope value goes into the volume curve (overwritten at build time) to avoid
  double application.
- Track envelopes (absolute semantics + hold over the whole range) are overwritten onto the take
  promotion data once `total_frames` is known; track envelope points are project-absolute
  seconds, sampled over the whole track frame domain `[0, project_end]`.
- An import is the start of a new track: there is no "parameter the user deleted", no projected
  fingerprint and no moment waiting for the original line. All three must be empty, or the next
  synthesis would think "the user deleted this parameter" or "this line was projected long ago".
- REAPER track pan (second value of VOLPAN) is imported as a common pan curve; REAPER and
  HiFiShifter pan signs are opposite, so the sign is flipped once at this boundary. Volume
  (first value of VOLPAN) is already imported as `Track.volume`.

## `process_item`

- The mixed-take item (MIDI active + audio inactive) currently imports only the active take;
  the limitation is recorded explicitly so data is not dropped silently.
- Take envelopes of MIDI takes (v1 boundary) are not consumed: HiFiShifter pitch lines depend
  on audio analysis (`pitch_orig`) and a MIDI take has no audio to analyse, so offsets have no
  landing point.
- A relative path with a `base_dir` is joined to an absolute path. Unsupported takes stay in
  the Clip (rendered as silence after switching), matching REAPER's mute/empty take semantics.
- Only the header/codec params are read for duration and sample rate and no waveform_preview is
  generated (avoids a full decode); waveform data is lazily loaded by the frontend through the
  current waveform API.
- Defensive clamp: extreme POSITION/LENGTH of a corrupt/forged RPP must not reach downstream
  frame vector allocation (legal projects are far below one day).
- Stretch markers: stretch markers are a Take property (markers first, Item cut afterwards).
  The segment mapping uses all markers as anchors (including anchors outside the window) and is
  then cut into segments by the item window; source coordinates of markers of a reversed take
  are mirrored back to the original media coordinates at build time. Without media duration
  (cannot mirror) it falls back to the single clip path with an explicit warning so the rate is
  not dropped silently.
- v4 boundary: the segment split path expands the active take into several single-take
  segment Clips, the other takes cannot follow the split and would be dropped silently, hence
  the explicit warning. Envelopes of inactive takes do not enter `ClipTake` yet (v4 boundary):
  traced to avoid silently losing user data (envelopes of the active take were promoted to
  track curves / PITCHENV).
- Segment overlap: overlaps reach into the content of the neighbouring segment (always
  feasible). The segment source window comes straight from the marker mapping (original media
  coordinates, start <= end). For a reversed segment the source position decreases from end to
  start as the timeline advances; the pre overlap reaches towards content earlier on the
  timeline = beyond the high end of the window, post is the opposite.
- Left-extending REAPER items: a negative SOFFS is kept as leading silence (engine, offline
  render and pitch analysis natively support negative `source_start_sec`).
- REAPER SNAPOFFS is an offset from the item start (project timeline seconds); a split only
  lands on the first segment, out-of-range values are clamped to the segment length.
- Synthesised fades between segments are linear (REAPER stretch segment default); item first/last
  edges keep the imported shape/curvature. The item's own head/tail fade: manual length into
  `fade_*` (REAPER index 1), auto crossfade length into `auto_fade_*` (REAPER index 2, only on
  the side with an auto mark); synthetic fades between segments stay manual (auto stays 0).
  After a split the auto value is zero and the manual value is restored correctly. RPP only
  carries the old axis (`D_FADE*DIR`); S parameters of the new axis are not in `.rpp` and are
  filled with 0 (same as the standalone app's "no such axis").
- Without stretch markers the take's play_rate is used. The window also comes from the shared
  solver (see `take_geometry`), so the two import paths can never diverge. Reverse + media
  duration unreadable follows the same contract as the degradation of `build_audio_clip_take`:
  keep host mirror coordinates and fall back to `[SOFFS, SOFFS + consumed]`, with no invented
  mirror axis (an earlier `expect` made the whole import command panic).
- The active take's channel mode placeholder: `sync_take_from_flat` writes this projection back
  to the active take, so the real value of the active take must be used, not 0. The active take
  projection is written back from the existing computation (including the zero-window
  fallback).
- Take envelope promotion: pitch and envelopes use the same global u-t affine mapping (take
  rate, see the single conversion point in `reaper_parser`), independent of stretch segments;
  frame range = item timeline span (segment clips exactly tile this span, so one write per item
  is enough).

## Envelope helpers

- `find_active_envelope` only matches exact type aliases: the old `contains("PITCH") || == "ENVSEG"`
  misjudged ENVSEG (the block name of clipboard track envelope segments, not a pitch envelope)
  as a pitch envelope.
- Envelope sampling: shape = 1 (square) holds as steps; other shapes are linear approximations;
  before the first point and after the last point REAPER hold semantics continue the first/last
  value. Boundary ownership: segments are `pos <= t`, so when t lands exactly on a point the
  point's value is taken (square switch, linear value both match REAPER).
- Overwrite priority: track envelopes / ENVSEG segments overwrite take promotion data: lay down
  the take contribution first, then overwrite the range covered by the track (or segment).
- Take promotion: mapping u = (t - item_start) x take_rate (global affine, independent of
  stretch segments; frame range = item timeline span). Pitch = static offset + PITCHENV sample
  (semitones, additive); volume/pan samples go into track curves; MUTEENV into the internal gate
  key.
- Frame iteration: iterates directly over the target sub-slice. The earlier
  `iter_mut().enumerate().filter(range)` scanned the whole track accumulator for every item
  (O(items x project frames), second-scale stalls on long projects); after the resize the target
  range is always in bounds.

## Helpers

Cross-platform absolute paths must pass through unchanged: an RPP may come from another
platform, `/Users/...` is not absolute on Windows and joining would give a forged path that
cannot exist (see `import_paths`).

## MIDI conversion

- CC / pitch bend / program change / aftertouch events become expression events. Time uses the
  same delta-tick accumulation and BPM conversion as notes; the return value stays in "source
  domain absolute seconds", and the caller then applies SOFFS / reverse / first-note alignment
  together with the notes.
- Reverse (PLAYRATE < 0): the source window content is mirrored in reverse order, consistent
  with the audio path "reverse consumption window" semantics, and the sign of PLAYRATE is never
  dropped silently (it used to import as forward).
- MIDI take volume envelopes are not consumed in v1 (see the MIDI branch of `process_item`),
  but the knob semantics stay consistent: with an active VOLENV the knob is neutralised
  ("envelope replaces knob").
