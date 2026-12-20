# mixdown.rs

Source: `backend/hifishifter-kernel/src/mixdown.rs`

Offline timeline mixdown. The file entry (`render_mixdown_interleaved`) stays independent of
the host; the host entry (`render_mixdown_with_pcm`) consumes only explicitly authorized PCM
and never opens a source identity as a file path.

## `QualityPreset`

Currently a placeholder: every call site passes the preset correctly, but
`render_mixdown_interleaved` never reads `MixdownOptions::quality_preset`, so changing it does
not change the output. Making it effective first requires defining what the two tiers differ
in (for example stretch algorithm/quality, analysis window). That directly affects the output,
and the stretch algorithm also decides time alignment: preview and export using different
algorithms would misalign, so the algorithm cannot simply be switched per tier. Any such change
needs an A/B listening check on real material. Until the semantics are completed the field is
"written but ignored"; do not base optimizations on it.

## `MixdownOptions::progress`

Overall progress of `render_mixdown_to_file` is the mix phase `[0, 0.92]` plus the encode phase
`(0.92, 1.0]`. Throttling (>= 50 ms) and monotonicity are guaranteed internally, so callers
need not limit the rate. Called directly, `render_mixdown_interleaved` reports the mix ratio
(`0.0..=1.0`, no encoding) and does not throttle; production paths go through
`render_mixdown_to_file`.

A separate channel is used instead of `renderer::progress` because that is a process-wide
`OnceLock` singleton: running concurrently with a background render pass would contaminate
counters and callbacks, and export runs under `spawn_blocking` and must be isolated from it.

## `MixdownOptions::cache_stats`

The export command reports "reused N clips" to the user and logs from it (same measure as the
background pre-render's `ClipOutcome::DiskHit`). Tests observe reuse directly through it, which
is more reliable than rewriting cache contents and watching the output change (that depends on
key stability across moments).

## `ProgressCallback`

A newtype rather than a bare `Arc<dyn Fn>`: `MixdownOptions` derives `Debug` and `Arc<dyn Fn>`
does not implement it, so embedding it would make the whole struct lose `Debug` (call sites
print it with `{:?}`). Wrapping it and hand-writing `Debug` (placeholder only) keeps the derive
for the other fields.

## `MIX_PHASE_END`

Mixing contains decoding, stretch/pitch DSP and formant processing and is by far the largest
part (pitch-edit of a long clip can take minutes); encoding is light (WAV writes
incrementally, MP3/FLAC buffer in memory), so 8% is enough to reflect the wait.

## `PROGRESS_MIN_INTERVAL`

The kernel loop has a checkpoint every 4096 frames; for 1 hour of 44.1k material that is a
dozen or so per second, which would flood IPC without throttling.

## `MixdownProgress`

Progress is counted per clip instead of "mixed output frames / total output frames". Multi-track
material overlaps heavily in time, so the per-clip accumulated frames far exceed the output
frames (4 full-length tracks accumulate 4x the total), and a frame ratio would saturate at 1.0
midway and stay there for a long time. Using "completed clips + frame ratio inside the current
clip" is naturally monotonic, unaffected by overlap, and isomorphic to the two-level formula of
`renderer::progress`. `begin_clip` is called at the start of each iteration, so a clip skipped
with `continue` is still counted.

## `build_loop_tiled_segment`

Loop source mapping, with `f` the consumed source frame index inside the segment:
forward `idx(f) = floor_mod(anchor + f, total)`, reverse `idx(f) = floor_mod(anchor - 1 - f,
total)`. The forward anchor is `round(source_start * in_rate)`, the reverse anchor
`round(source_end * in_rate)` (exclusive end). Crossing the file boundary wraps to the other
side, i.e. "loop the original audio file", consistent with the REAPER Loop source. The output
stays in natural time order (the reverse direction is already expressed by the decreasing
indices, so callers need not reverse the whole output).

Implementation: between wrap points the source index is contiguous, so the function copies
whole runs to the boundary with `extend_from_slice` instead of per-frame modulo + per-sample
push. For long outputs (many loop periods) the per-frame cost drops to memcpy level.

## `SourceRead`

After windowing, "which part does this clip read" decides three things at once: which part the
kernel slices, how long a window the caller must fetch for it, and whether the two agree.
Keeping the criterion in this one function, called by both sides, avoids two copies that
silently drift apart.

## `clip_loop_tile`

Returns `(clip-local offset in seconds of the window start, absolute anchor of the first frame,
consumed source frames)`.

Semantics: Loop wraps modulo the whole file (forward `floor_mod(anchor + f, D)`, reverse
`floor_mod(anchor - 1 - f, D)`; anchors as in `build_loop_tiled_segment`).

Why only the export-window-intersect-clip consumption is materialized: tiling the whole clip
produces several full-size buffers at transient peak (tiled segment + resample copy + formant
output) in the "partial export / long loop clip" scenario, and an allocation failure aborts the
process. The anchor advances by the same number of consumed frames as the window start, so the
content phase does not change.

Why the window start is quantized to a 1 s grid: waveform peaks and range export call this
function repeatedly with arbitrary floating-point windows. With the raw window, the Loop+Formant
cache key would change on every scroll/zoom, recomputing the whole Formant DSP and flushing the
LRU. After quantization a sliding window hits only a small set of keys; the extra boundary
frames are trimmed by the [export window intersect clip] intersection and do not affect the
output content or the fade phase.

Why one function provides these numbers: segment building, the Formant cache key and the
fade/curve phase all need them; if any of them recomputed them, a later change would silently
drift, the key and the content would no longer correspond, and caches would poison each other or
never hit.

## `clip_source_read`

`window` is the project time window (seconds) of this render. The non-Loop read set does not
depend on it (the kernel always materializes the clip's whole consumption window and mixes by
window); the Loop tiled segment slides with the window, see `clip_loop_tile`.

Why Loop sometimes needs the whole media: wrapping turns the needed frame set into the shape
`[a, D) U [0, b)`, which a single-interval window cannot express. Then the whole media is
requested (same as before windowing, so no regression). As long as this round's consumption
does not cross the media end it is still a plain interval and can be windowed.

## `media_duration_sec`

It is separate from `clip_duration_sec_from_wav` because after windowing "how long is the
buffer" no longer equals "how long is the media". The duration must be computed from
`total_frames`; otherwise a 0.3 s window would make a 332 s source look like 0.3 s and the
leading/tail silence and the loop modulus would both be misplaced.

## `MixdownPcm`

Why a window and not the whole media: in the old shape `samples` was always the whole media, so
"how long is this buffer" answered three questions at once: the media duration, the loop
wrap modulus, and the segment this render really reads. The three were tied together, and the
price was that every renderer paid memory for the whole source: a 0.3 s ARA region referencing
332 s of material had to carry 112 MiB while it only reads about 13 k frames.

Split up, each question has its own answer: `total_frames` is the media frame count (duration
and wrap modulus come from it), `origin_frame` is the source frame of `samples[0]`, and
`samples` covers only the segment this round really reads. All "absolute frame" arithmetic in
the kernel stays in the media frame domain and subtracts `origin_frame` only when samples are
actually fetched (see `MixdownPcm::slice`).

An insufficient window must fail loudly: `slice` returns an error when out of range, with no
clamping and no zero padding. Missing a segment sounds like "some audio dropped somewhere",
the hardest of all defects to attribute. The window size is given in one place by
`clip_source_read`, shared by kernel and caller, so the two cannot each derive a copy that
silently drifts.

## `SourceIdentity`

Why not hash all samples: that is an O(source length) scan on every render (332 s of stereo is
about 29 million samples), while the only question to answer is "are two render inputs the same
generation of content". The generation is declared by the host (`version`), and the fallback is
the existing content fingerprint (`stamp`); both are O(1) / O(4096) reads.

Why "same generation but content rewritten in place" is still recognized: `stamp` is the
existing fallback measure of the system (publish dedup and `source_file_fingerprint` use the
same function), so "the render notices the content changed" is not weaker than "the editor
notices the content changed".

Why the error direction is safe: even if the identity is coarser than the real content, the only
consequence is that two renders with identical content share one cache entry, because the DSP
key also hashes the segment actually processed byte by byte (see the
`hash_f32_slice(pcm_stereo)` call in `apply_host_pitch_edit`). It can never make two different
audio segments share an entry.

## `host_pcm_hash`

The id is mixed in as well: two sources can have the same generation, geometry and even the same
first 4096 samples (for example two copies of the same silence). Judging by `stamp` alone would
merge them into one cache entry; the result would still be correct (the segment content is mixed
into the key separately) but "which source" would vanish from the key entirely. The id is its
anchor. Per-sample hashing is no longer used, see `SourceIdentity`: it would add only "finer
content differences within one generation", and `stamp` already covers that.

## `apply_host_pitch_edit`

Curve index domain: all samples are read with the convention `values[0]` = frame 0 of this
clip's curve, and `clip.start_sec` is also the zero point of that domain. Both call paths feed
their own zero:

- App / export path: an array in the project absolute domain, so `values[0]` = project second 0;
- ARA path: `input.rs` replaces this entry with an array whose zero is the clip-local zero and
  sets `clip.start_sec` to 0, so `values[0]` = frame 0 of this clip.

So this function neither needs nor should define another zero. Round8 plan section 1 (R1-R4) was
once suspected as the root cause of the "curve offset after split"; checking them one by one
showed they are self-consistent, and the real offset was on the projection side (see
`CurveDomain` in `parameter_atlas.rs`). The original formulas are kept and the reasons they are
correct are written down so the next round does not change them again on the same guess.

Source F0: the content-addressed per-clip analysis comes first, the project-domain root-track
curve is the fallback. The main source is no longer `entry.pitch_orig` because that is the
project-domain root-track array, and the kernel's invalidation criterion
(`pitch_analysis::build_root_pitch_key`) hashes every clip's id / start / length / rate / source
window, so any host edit (split / move / trim) changes it and `ensure_params_for_root` then
clears `pitch_orig`; on the plugin side every model update also sets it to `None`. After the
clear, sampling by absolute time gives a non-empty all-zero curve, which bypasses the vocoder
`is_empty` guard and renders silence; together with breath separation's "mix the noise branch
back at unit gain" that was the field report of "only breath remains".

The content-addressed per-clip cache (`pitch_clip::get_clip_pitch_midi_global`) is keyed only by
source path + file signature + frame period and is independent of clip geometry, so split / move
/ trim never invalidate it. The App path (`maybe_apply_pitch_edit_to_clip_segment`) has always
used it.

Fallback: when the content cache is not built yet (analysis not ready, or a synthetic fixture
writes the curve directly), the project-domain source is used. On the production ARA path both
are the same source (`assemble_pitch_orig_from_cache` reads the same content cache), so the
fallback has a value only while the cache is not ready, which is exactly the window of "still
audible", and it must still pass the renderability guard below.

The one-shot readout: the most expensive field problem was "the two keys differ", and the two
keys never appeared together in the log. That line prints the key itself (a readable string, see
`clip_pitch_key`), so "why can it not be read" shrinks to a string comparison. At most three
lines per process; more would repeat the same thing 52 times.

Pitch offsets: `compute_clip_export_pitch_offsets` counts from frame 0 of the clip, while
`pitch_edit` frame numbers count from frame 0 of the curve. They coincide only when the clip sits
exactly at the curve zero: on the ARA path `input.rs` sets `clip.start_sec` to 0; on the App /
export path `clip.start_sec` is the absolute project position and the curve is also in the
absolute domain, so frame 0 of the clip corresponds to curve frame `clip.start_sec * 1000 / fp`.
The offsets start must therefore be shifted by `clip.start_sec`. Without this term the App path
sub-track offsets would be advanced by `clip.start_sec` seconds; with one too many (as the old
code did on ARA) the whole range would be delayed by one split point.

It deliberately does not read `ExportPitchOffsetFrames::voiced` and does not call
`compute_clip_take_pitch_offsets`: the renderer's semantics for "this frame has no F0" is "do not
transform" (the `filter(|value| **value > 0.0)` below), while the export-side fill of
unrecognized frames exists as compensation "so the host's continuous control signal does not
jump". Moving that fill into the renderer would change what the plugin itself hears; that is a
different change and not a correction of the export format.

Same start formula: `compute_clip_export_pitch_offsets` reads project frame
`round(start) + local` via `frame_grid::clip_frame_window`, so this function must write to the
same frame number. With a separate rounding on each side (this one used `floor`), what gets
written is "the original value of this frame + the offset of the next frame", a baseline of one
frame paired with the edit of another, a value that is neither this frame's target nor the
neighbor's.

Why out-of-range frames are skipped: falling back to 0.0 when `pitch_orig` is out of range would
turn the target pitch into a bare offset (+2 semitones = MIDI 2, about 2.9 Hz), still positive,
passing the renderability check and reaching the vocoder, which outputs ultra-low-frequency
noise. Frames not covered by the curve have no basis for an offset, and keeping the original
`pitch_edit` value is right.

Why `clip.start_sec` is passed to the vocoder: its two f0 callbacks (`clip_midi_at_time` and
`edit_midi_at_time_or_none`) use two different domain assumptions: the former takes "absolute -
clip_start" as local, the latter indexes by the absolute time directly. For both to read the same
frame, `clip_start_sec` must be the zero of this curve, and it is: the ARA path sets
`clip.start_sec` to 0 and replaces the curve with a clip-local array, while on the App path both
are in the project absolute domain. The field is right on both paths, so no branching is needed;
the real fix was elsewhere (see `input.rs` and plan section 1).

## `decode_cache_key`

Folded only on Windows: NTFS and common FAT systems are case-insensitive and both separators are
equivalent; when one file appears on two clips in different spellings (different case or
separator), the raw key would turn dedup into two decodes. Unix file systems are case-sensitive,
and folding there would wrongly merge two really different files.

## `SegmentBuf`

Not always `Vec<f32>`: a formant cache (`formant_cache`) hit returns an `Arc<Vec<f32>>`, and the
read-only paths that follow (time-stretch input, the mix loop, render-cache backfill) can share
it directly. The old implementation `.clone()`d unconditionally, so every hit clip paid for a deep
copy of the whole stereo PCM. Only when mutation is really needed (pitch edit, breath mix-in) is
it materialized with `into_owned()`.

`SegmentBuf::as_mut` must materialize rather than edit in place: the `Shared` Arc shares one
buffer with the formant cache, so in-place modification would poison the cache entry. Only when
`try_unwrap` succeeds (the cache has evicted it and this is the only copy) is zero-copy in-place
editing allowed.

## `pass_summary!` in the mix loop and `peak_dbfs_bucket`

One summary per render task, and identical counts are not printed twice. The old implementation
was "one line per window + a string of floats" (5 152 lines, 1.2 MB in a 3-hour session, 15% of
the whole log), while what it carried was effectively these six counts. `pass_summary!` prints
only when the counts change.

Why `frames` is not among the counts: the dedup key is "this set of counts", and `frames` is the
input size of each render. Pasting 52 items gives 52 different frame counts, so "the same set of
counts" never holds and every pass printed a line (7 383 lines in the field). The frame count is
an input, not a conclusion; "how many passes were rendered" is answered by `[render] published`.

The peak became whole dBFS: `max_abs` is the only reading of "does this pass have sound at all"
and must stay, but the raw 1e6 fixed point has six significant digits and no two passes would be
equal, which would turn this reading into another "never repeats" field. Whole dBFS keeps "is
there sound and how loud" while making the count vector truly stable in the steady state (-120
means fully silent). It is also the smallest scale a human can read and enough for "is there
sound, roughly how loud". The bucket is computed as "dB below zero" because the `pass_summary!`
fields are `u64` and cannot hold negatives.

## Export reuse of the whole-clip render cache (mix loop)

Reuse is allowed only when "the audio the export is about to produce right now" corresponds byte
for byte to "what is stored in the cache" (the whole clip, starting at clip-local frame 0,
including leading silence). All of the following are required, and each has a matching fact in
the code (see the contract in `render_key`):

1. `apply_pitch_edit`: otherwise export does no DSP at all, while the cache holds post-DSP output;
2. non-Loop: a Loop segment is a tiled segment of the quantized export window and does not
   correspond to the whole clip;
3. no leading silence: the cache starts at clip-local frame 0 (including leading silence), the
   export does not;
4. `playback_rate == 1`: DSP replaces the buffer (internal stretch) only when rate != 1, and
   length preservation keeps the downstream geometry (`seg_frames` -> fade zone, mix range)
   unchanged frame by frame;
5. no tension: tension has moved into the vocoder (`audio/rd_tension.rs`) and is part of the
   render, not a separate post-processing variant. It already takes part in the render key, but
   export reuse also requires "cache shape == export shape"; with tension active a cache entry
   may predate the tension edit, so it is still not allowed;
6. `segment` length == clip local frames: equal to the cache length and to the length downstream
   expects, which rules out fade phase drift caused by length mismatch at runtime.

Why breath can be reused: the main PCM in the cache is "harmonics (breath_gain=0)", and breath
is an independent stem mixed in live by the breath_gain curve at playback (see
`audio_engine::mix::sample_clip_pcm`). That holds on the premise `chain(gain) = chain(0) + noise
* gain` (the preview side's "one HNSEP + one HiFiGAN" optimization rests on the same linear
relation). Export reuses the same measure: it takes the cached main PCM and stem and mixes the
result with the same sampler along the same curve (see the `used_cache` branch). But export does
not backfill breath entries: on a miss, export goes through the in-chain mixed result, which is
not the same shape as the cached "harmonics + stem", and writing it would poison the playback
path (see `store_ok`).

Breath-layer mix-in happens only when the cache was used: on a miss the chain has already mixed
by breath_gain and mixing again would duplicate it. The formula matches playback exactly:
`out = harmonic + stem * breath_gain(absolute time)`, with the absolute time converted to the
same frame basis as playback (`round(clip.start_sec * sr) + clip-local frame`), avoiding
sub-sample disagreement with monitoring at curve sampling boundaries.

Backfill happens only when this render really succeeded and produced the cache-contract shape:
on failure `seg` is still unprocessed source audio (the kind of half-product
`render_single_clip` explicitly refuses to cache), and a breath clip that missed produces an
"in-chain mixed result" unlike the cached "harmonics + stem"; writing it would poison the
playback path (so export is read-only for breath).
