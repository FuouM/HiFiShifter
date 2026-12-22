# mixdown/host_pcm.rs

Source: `backend/hifishifter-kernel/src/mixdown/host_pcm.rs`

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

The content-addressed per-clip cache (`pitch_analysis::cache::get_clip_pitch_midi_global`) is keyed only by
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
