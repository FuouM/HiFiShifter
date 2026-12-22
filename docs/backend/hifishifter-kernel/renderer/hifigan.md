# hifigan.rs

Source: `backend/hifishifter-kernel/src/renderer/hifigan.rs`

Renderer implementation based on NSF-HiFiGAN ONNX.

F0 data source: the `midi_at_time` callback shares one F0 source with `WorldRenderer`:

- `clip_midi`: the raw MIDI curve from the analysis (aligned to the timeline);
- `pitch_edit`: the user-edited target MIDI curve (0 = no edit).

Switching between the two chains needs no re-analysis; the existing `clip_midi` is reused. If
`clip_midi` is empty (analysis not finished) inference is skipped and the raw PCM is returned.

Chunk cache: long audio inference uses its own chunk cache, which is invalidated naturally by
comparing `param_hash` and is not affected by the clip-level `invalidate_clip_all_caches`.

## `ChunkCacheEntry::waveform`

`Arc` instead of a bare `Vec`: on the hit path (HIT branch) the whole-chunk waveform is handed to
the assembler, which only reads it (`is_finite` scan plus `accumulate_chunk` OLA). Cloning by
value would mean one whole-chunk memcpy on every hit (default chunk 10 s, about 1.7 MB; a re-render
of a 3-minute project is about 30 MB of pure copying). With shared ownership a hit costs one
reference count.

## `Key`

Chunk cache key: `(clip_id, channel index, mel frame of the chunk start)`.

Why the channel index is required: true stereo (Normal/Swap with a two-channel source) feeds the
same clip to the processor twice **interleaved** with `channel_index = 0/1` (see the per-channel
fan-out in `pitch_editing::maybe_apply_pitch_edit_to_clip_segment`), and the parameter hash
**includes** `channel_index` (contract: `ClipProcessContext::channel_index` in
`crate::renderer::traits`). Without the channel index in the key, the second access only sees the
entry left by the first: the hashes differ, so it takes the STALE branch and is `remove`d, and both
channels are fully re-inferred on every render (measured: ch0/ch1 alternating with unchanged
parameters, hits constantly 0). This is the two directions of the same contract: missing the
channel index would otherwise also let "the second channel hit the first channel's inference
result".

## `CURVE_INFLUENCE_MARGIN_SEC`

Influence radius (seconds) of curve edits on audio **outside the chunk**. The chunk hash window
must be widened by this much, or every edit leaves old audio at chunk boundaries:

- the mel analysis window (`n_fft` 2048 at hop 512) makes one mel frame affect about +-23 ms of
  audio;
- tension runs STFT/ISTFT in the **waveform domain** (`N_FFT` 2048, `HOP` 256) plus a 20 ms Rd gain
  smoothing; one tension sample was measured to affect about +-60 to 90 ms of audio.

0.1 s covers both with margin. It costs a few extra f32 values; locality is unaffected.

## `chunk_debug`

Why TRACE and not WARN: every HIT / MISS / STALE of the chunk cache is **normal** cache behaviour.
The old implementation logged them at WARN, and a single render of a 332 s source could emit over a
thousand WARN lines and drown real failures. The failure paths (poisoned cache lock, failed write)
have their own warn/error and are unaffected.

## `HiFiGanRenderer::render_with_formant`

`tension_curve` is **not applied here**: the caller already applied tension to the waveform before
mel analysis (see `apply_rd_tension` in `chain.rs`). It is passed only so that it **takes part in
the chunk hash**: a tension change changes the waveform fed to the vocoder, and the hash must
notice, or stale chunks are hit. The curve is sliced per chunk time range by `compute_param_hash`,
so only chunks intersecting the edit are invalidated (see the extra_curves note of
`compute_param_hash`).

Unusable source F0: why not only `is_empty`: see `pitch_curve_is_renderable`. An all-zero curve
would pass through and render silence or, with separation, only the breath: exactly the shape of
the field report.

`pitch_orig` must be `clip_midi`: `midi_fn` falls back to it where `pitch_edit` has no edit, so it
**does** feed the vocoder input. Passing an empty slice (an earlier version) excluded the source
F0 from the inference cache key: re-running pitch analysis (`pitch_orig` changes while
`pitch_edit` stays because the user already edited) would hit chunks rendered with the old F0.

`curves_snapshot.pitch_orig` is a **clip-local** curve (index 0 = clip start, see
`build_clip_input_pitch_curve`), while the hash window is absolute timeline seconds, so the curve
origin must be declared for the slice to match the localised read of `clip_midi_at_time`. Slicing
the local curve by absolute index (an earlier version) misaligned the chunk hash and the actually
read curve interval by one clip start: with the clip away from the timeline origin, a pitch edit
would hit stale chunks rendered with the old F0.

Removed per-segment synthesis cache lookup: there used to be a `compute_param_hash` over the whole
curve slice here (hundreds of KB to MB of byte-wise FNV for long clips) followed by a global-lock
lookup of `(clip_id, param_hash)`, but nothing in the repository ever inserted into that cache
family (deleted in the 2026-10 review), so the hit branch never ran and every render paid for a
full-range hash plus a global lock. The cache that actually works is the **chunk** cache below
(hash per chunk slice, `chunk_hash`), which was unaffected.

Formant out-of-range semantics is FallToDefault (=0): interpolating further would mix in the last
value and frac, producing a 0..last-value sawtooth oscillation that pollutes the audio after the
last parameter point (bug reproduction: after the last formant-shift point the shift should fall
back to 0, but a violently jittering 0..359 shift was rendered).

Chunk hash window: the callback gives the **absolute time in seconds computed in the model
domain**, and this code only does `seconds x output sample rate`. Do **not** recompute it with
`mel_start * 512`: that adds a model-domain sample count to an output-domain frame number; the two
agree only at 44100 output and are off by about 8% at common device rates such as 48000, which
puts the chunk tail outside its own hash window so that editing there hits a stale chunk instead
(see the vocoder-side `chunk_time_span` docs). The window is also widened by
`CURVE_INFLUENCE_MARGIN_SEC`, because chunk audio is also affected by curves outside the window.

Why check `debug_enabled`: same discipline as the five per-chunk sites below: when debugging is
off, do not pay for `format!` first (this point is reached on every render).

Parameter hash without waveform fingerprint: a waveform fingerprint is only meaningful if it is
bit-exact, but Rd tension runs STFT/ISTFT over the whole signal, and even at unedited places the
round-trip error of only 2e-16 is enough to change the fingerprint of **every** chunk, so editing 1
second re-inferred the whole clip (measured). Comparing by "the curve values in this chunk's
interval" invalidates only chunks that intersect the edit; the others keep hitting.

## `HiFiGanRenderer::render_mel_stretch_with_formant`

Same criterion as `render_with_formant`: an unusable source F0 (empty or all 0) is not inferred.
The caller (`chain`) already reroutes the unusable case to external stretching before this
function, so this is a defensive fallback.
