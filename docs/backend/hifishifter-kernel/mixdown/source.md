# mixdown/source.rs

Source: `backend/hifishifter-kernel/src/mixdown/source.rs`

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
