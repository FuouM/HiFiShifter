# mixdown/pitch_stage.rs

Source: `backend/hifishifter-kernel/src/mixdown/pitch_stage.rs`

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
