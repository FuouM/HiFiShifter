# clip_analysis.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/clip_analysis.rs`

Per-clip analysis: frame levels, F0 to MIDI, grid alignment, the whole-file escape valve and
the draft warm-up. Moved here from the former `pitch_clip.rs`.

## `compute_frame_levels`

Why peak and not RMS: the DYN panel draws the **peak envelope** (min/max columns of the
waveform mipmap). Only a baseline with the same definition makes "dashed line = original"
follow the unedited waveform, and lets the user see the waveform follow a drawn target level
immediately: the core feedback loop of this parameter. With RMS the waveform would
systematically sit one crest factor above the curve (3 dB for a steady sine), so the dashed
line and the waveform, and the curve and the waveform, would always differ.

The gain is a ratio (`target / original`), so the definition only decides "how loud is 1.0"
and does not affect gain correctness; using the peak anchors it at the DAW peak meter's 0
dBFS.

The time grid must be defined by real division (never round the hop first): the center of
frame `h` is fixed at `h x (fp/1000) x sr` seconds. When this is not an integer number of
samples (44.1 kHz + 5 ms frames = 220.5 samples/frame), rounding the hop first and accumulating
is wrong: `round(220.5) = 221` advances every frame by 0.5 sample extra, accumulating a drift
of 2.27 ms/s, already 68 ms at 30 s (about "detected value 0.07 s left of the real one"), growing
linearly and misaligning against the real audio frame by frame. Rounding only happens when
converting **that frame's window boundaries**.

## `align_to_level_grid`

Why the level wins: the level frame count is defined by the **real sample count**
(`ceil(samples / real hop)`, see `compute_frame_levels`), while the f0 frame count is the
pitch detector's own convention (FCPE measured one frame short of the level). Both curves go
into the same `CachedClipPitch` and downstream (`trim_and_resample_*`, assembly, export)
assumes they are frame-aligned; a one-frame mismatch shows up as the two curves of the same
clip being shifted by one cell, with no error.

## `analyze_clip_for_syllables_isolated`

The only difference from `analyze_clip_for_syllables` is that it does **not write the result
into the global render cache**. Audio analysis always runs on the slow-lane worker, while the
global cache is a shared resource the render thread also reads and writes; letting one
explicit analysis push a whole long source into the render cache would evict entries that are
really needed and would let an "analysis failure" leave a half-usable cache behind.

## `analyze_clip_pitch_and_level_cancellable`

Why it exists: analysis of very long material can last minutes. Without cancellation between
chunks, after the user switches projects the old material has to finish entirely before
anything is released, and the analysis working set is exactly where the memory peak sits. A
hit returns `None` and the caller treats it as "no result" (the result belonged to the
abandoned project anyway).

The frame grid: `midi` and `level` must be frame-aligned, enforced at this one place. They are
produced by **two different paths**: level via `compute_frame_levels` (frames =
`ceil(samples / real hop)`), pitch via FCPE (frame count is the model's own convention, measured
**one frame short** of the level). Downstream (`trim_and_resample_*`,
`assemble_pitch_orig_from_cache`, export) assumes one grid; a one-frame mismatch shows up as
the two curves of the same clip shifted by one cell, without any error. The level wins because
its frame count is defined by the **real sample count**, while the pitch count is a detail of
the model implementation: the shorter one is padded with silence (0, the same meaning as "no
F0 in this frame") and the longer one truncated, never padding the level the other way.

The failure branch is a real failure but rate-limited: one per clip; one bad source can fail a
whole batch and per-clip ERRORs would wash out the genuinely unique one.

## `analyze_whole_source`

Why it is kept: two uses.

1. The escape valve when `HIFISHIFTER_PITCH_CHUNK_SEC=0`: chunking introduces sub-frame
   approximations at chunk boundaries, and when chunking is suspected one switch returns to
   the "exactly as before" behavior;
2. The **reference baseline** of chunked results: regression tests compare the two frame by
   frame (see the test module of this file).

The cost is memory linear in the material length: 1 hour of 44.1 kHz stereo peaks at about
1.9 GB, hence it is off by default. Add new analysis logic to the chunked path, not here.

Details inside: the analysis rate is always 44.1 kHz and most material already is.
`linear_resample_interleaved` does `input.to_vec()` when the rates are equal, i.e. copies the
whole decode once more (1 hour of stereo = 1.27 GB); move it instead, the source buffer is not
used afterwards (the decode path of `audio_engine/io.rs` already does the same for long
audio). After resampling the decode buffer is released explicitly, otherwise it lives to the
end of the analysis (the whole stereo PCM on long material).

Why mono is f32 and not f64: FCPE's input is f32 anyway and the first thing it does internally
is convert the whole f64 to f32; level analysis only takes the peak inside a 20 ms window. f64
would double the resident size of the whole material and convert it back at the inference
entry: two extra 635 MB buffers on 1 hour of material. Accumulation (mean / peak) still uses
f64 scalars, so precision is unaffected.

Per-frame level uses the DC-removed but **unnormalized** signal: normalization (scale) is a
dynamic-range stretch prepared for FCPE; counting it into the level would make loudness
repeatedly rewritten by "how loud this segment is" and DYN's target level would lose its
absolute meaning. The level is computed first and `mono` is then normalized **in place**; the
other order needs another full copy of the pre-normalization form.
