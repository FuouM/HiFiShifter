# chain.rs

Source: `backend/hifishifter-kernel/src/renderer/chain.rs`

`ProcessorChain`: a composable chain of stages. Each `ProcessingStage` takes the PCM produced by
the previous step and returns new PCM; `ProcessorChain` runs several stages and implements the
`ClipProcessor` trait. Built-in stages: `WorldVocoderStage` (WORLD vocoder synthesis) and
`HiFiGanStage` (NSF-HiFiGAN synthesis). Preset chains: `world_chain()` and `hifigan_chain()`.

## `TENSION_ACTIVE_EPSILON`

Defined in `param_defaults.rs` (a crate leaf shared with `state`).

Threshold that decides whether the tension curve is "active". It has the same order as
`pitch_editing::hifigan_tension_active_for_clip` (tolerance 1e-3): a curve that is near 0 overall
counts as unedited, so no HNSEP separation and no per-frame Rd fit run for nothing.

It is `pub(crate)` because `state::TimelineState::migrate_legacy_breath_separation` also uses it
to decide whether the curve deviates from the default. The two places must share one source:
separate thresholds would drift, and the drift here means "the migration turns the switch on for
no reason and runs HNSEP for nothing".

## `HIFIGAN_PARAM_DESCRIPTORS`

`breath_enabled` means "do harmonic/noise separation", not "breath switch": the breath curve and
the tension curve both depend on this separation (Rd tension only acts on the harmonic branch).
It was renamed so the UI no longer presents this global precondition as a property of
`breath_gain`.

`formant_shift_cents` range is +-1200 cents (+-1 octave), aligned with OpenUtau hifisampler's
gender (gender +-100 = +-1200 cents). Sign: positive = formant shifts **up** (thinner voice),
opposite to OpenUtau's gender: `gender = -formant_shift_cents / 12`. Curve semantics are
identical to before the range was widened, only the allowed range is larger, so existing projects
are not affected.

## `resolve_noise_gain`

Resolves the constant mix gain of the noise branch. **A missing curve returns 1.0**, i.e. the
noise is added unchanged. This is "default unchanged", not "default off": when tension is active
but breath is off, the mix path is also reached (see `needs_separation` in
`HiFiGanStage::process`). Treating a missing curve as 0 there would silently delete the whole
noise branch (sibilants, breath, hiss), which sounds like "muffled diction, consonants gone".
Same semantics as OpenUtau's `NoiseGain(breathiness=0) == 1.0`.

## `sample_curve_at_abs_sec`

Samples an automation curve at an absolute time (first point = timeline 0, frame period
`frame_period_ms`). **Out of range = hold-last**: beyond the last point the last value is
returned, consistent with `audio_engine/mix.rs::sample_automation_curve`.

Why hold-last: preview and export share the same curve but use different sampling functions.
Preview goes through `mix.rs` (hold-last), export through this function. Historically this
function fell back to `default_value` out of range, so **the same `breath_gain` curve sounded
different in preview and export**: after the drawn section the preview held the last value while
export suddenly jumped back to the default gain. With hold-last both agree, which also matches
the intuition "hold wherever the drawing ends".

Why not interpolate to the default: an early implementation clamped `i1` to the last element and
kept interpolating, producing decaying/oscillating values between `default ... last value`.
Hold-last is a constant and avoids the problem.

## `align_noise_stem_to_len`

Aligns the noise (breath) stem to the timeline length of the harmonic output.

Stretching (playback_rate != 1) must not use linear resampling: breath noise is not white noise,
and its spectral envelope (formant shape) scales by 1/rate under linear resampling. Slowed
down, the breath gets muffled (spectrum halved); sped up, it gets brighter and aliased, which
sounds like "the breath was not stretched correctly". The same external stretch algorithm as the
harmonic branch is used (still linear when the user picked Linear). Mel Stretch only acts on the
harmonic branch; running HiFiGAN resynthesis on noise would inject harmonic artefacts.

Mixing by `min(harmonic, noise)` would be worse:

- With `playback_rate < 1` (stretched longer) the harmonic is longer than the noise and the
  output is truncated to the noise length: the tail of the stretched clip is lost (sounds like
  "the next audio got cut off").
- With `playback_rate > 1` (shortened) the noise is longer than the harmonic and the noise tail
  is dropped.

## `HiFiGanStage::process`

Curve resolution: `cc.extra_curves` has already passed the upstream gate. When the switch is off,
`hifigan_tension` is stripped at the single construction point of `ClipProcessContext`
(`pitch_editing::maybe_apply_pitch_edit_to_clip_segment`), so `tension_curve` is naturally `None`.
The switch must **not** be re-checked here, and should not be: two coexisting criteria are exactly
the drift source this project has seen. The tension activity definition matches the render key, so
a curve that exists but is all 0 does not run HNSEP for nothing.

Gate of the separation path:

- Why tension also requires separation: Rd tension only reshapes the **harmonic** structure
  (`audio/rd_tension.rs`), and the harmonic/noise branches only exist in `process_breath`, which
  calls HNSEP to get `(harmonic, noise)`. Without separation there is no "only touch the
  harmonics". This matches OpenUtau's `NeedsSeparation = HasTension || ...`.
- No HNSEP when the switch is off: `breath_enabled` (UI name "Breath Separation") is the **shared
  precondition** of breath and tension. When it is off, upstream already strips the `breath_gain`
  and `hifigan_tension` curves from the data, so `tension_active` is necessarily `false` and
  `needs_separation` equals `separation_switch_on`: no HNSEP inference cost at all.
- The `tension_active ||` term stays: it expresses the fixed fact "tension itself needs
  separation", not a possible trigger. If someone removes the curve stripping later, this still
  correctly demands separation instead of silently dropping tension.

Never degrade silently: the historical implementation only logged and took the non-separation
path, which **does not read the tension curve at all**: the user drew tension and heard nothing,
with no hint in the UI, the hardest class of defect to diagnose. Now an error is returned: the
clip render fails and nothing is cached; `render_background_pass` logs it and keeps waiting (same
convention as "pitch processor failed"), and a retry succeeds once HNSEP recovers.

Non-breath path: when the source F0 is unusable (empty or all 0) mel stretch is impossible
(HiFiGAN needs pitch excitation). The fallback stretches in place with the external algorithm so
the output frame count matches the promise of "the processor stretches internally". The caller has
already skipped the external pre-stretch; returning the raw PCM here would mean "not stretched
outside, not stretched inside", truncating or zero-padding the output.

## `HiFiGanStage::process_breath`

Separation path: HNSEP splits harmonic/noise, the harmonic branch gets Rd tension, the harmonic
goes through HiFiGAN (mel stretch or external fallback), and the noise is aligned to the timeline
length and mixed by `breath_gain`.

Why tension is applied here: Rd tension **only reshapes the harmonic structure**. The noise branch
(sibilants, breath, hiss) must be preserved unchanged, otherwise everything above 1 kHz is boosted
indiscriminately and sounds "harsh / metallic". The harmonic/noise branches only exist inside this
function, so tension must be applied here (as in OpenUtau `HifiFeatures.Generate`: separate first,
apply Rd to the voiced part, mix last).

Order: tension acts **before mel analysis**, in the **waveform domain** (STFT, modify the
spectrum, ISTFT to a new waveform); only then does `render_with_formant` extract the mel and hand
it to the vocoder for resynthesis. Tension must not move into the mel domain: the Rd gain is
applied at the harmonic positions of the **target pitch**, while mel analysis additionally scales
the frequency axis by gender, and mixing the two would contaminate each other.

Parameter `tension_curve`: tension (-100..100), may be resolved per clip or per track.

Why the breath switch is not a parameter: the noise branch is **always** mixed back (a missing
curve takes the default gain 1.0, i.e. added unchanged). The breath switch only decides whether
the caller resolves and passes the `breath_gain` curve and does not affect the mixing logic here.
Whether this path was entered with "breath on" or "only tension on", the noise must be returned at
unit gain, otherwise turning tension on would delete sibilants/breath entirely.

Harmonic branch: with a usable F0 (`clip_midi`) HiFiGAN mel stretch/render is used, otherwise the
external stretch; both outputs have the timeline length `out_frames`. The criterion is not
`is_empty`: a non-empty but all-zero curve has no excitation either and must fall back, otherwise
the vocoder renders silence while the noise branch is still mixed back, leaving only the breath
(a field report).

With breath off the noise branch must still be mixed back at **unit gain**. Why the harmonic
cannot be returned directly: this path is also entered when tension is active (see
`needs_separation` in `HiFiGanStage::process`). Returning only the harmonic would delete the whole
noise branch (sibilants, breath, hiss), sounding like "muffled diction, consonants gone".
OpenUtau does `x = NoiseGain(breath)*(wave-h) + voiced`, and the default breath 0 corresponds to
`NoiseGain(0) = 1.0`, i.e. **mixed back unchanged**. So the default gain 1.0 continues through the
mix path instead of returning early.

Fast path: only when a curve is present **and** uniformly zero (e.g. when computing
harmonic_only for `BreathNoiseCache`) can noise mixing be skipped. A **missing** curve must take
the mix path: the descriptor default of `breath_gain` is 1.0 (no drawn parameter line means "use
the default gain overall"), and the preview path mixes its breath stem at the default 1.0 too (see
`audio_engine/mix.rs`). Treating missing as 0 and returning the harmonic would lose the whole
breath on export: "preview fine, export without breath" was caused by this branch. When breath is
off the fast path must not be taken either: a missing `breath_gain` curve makes `map_or(false)`
false, so there is no early return and it falls to the constant "gain = 1.0" branch below, which
mixes back unchanged. Treating "breath off" as "skip noise" would reintroduce the defect above.

Alignment: the noise stem and harmonic are aligned to the same timeline length before mixing. Not
`min(harmonic, noise)`: that cuts the harmonic tail after stretching. Not linear resampling: the
breath spectral envelope would be scaled by 1/rate (muffled / aliased); a high-quality time
stretch consistent with the stretch algorithm is needed.

Explicit guard: align returns an empty `Vec` when the noise stem is empty and `zip` would produce
empty output; unchecked, `mixed` would be an empty vector returned as the result and the harmonic
branch would be lost entirely. In the current call graph `infer_harmonic_noise_mono` guarantees
noise has the input length, an implicit cross-module invariant; instead of depending on it, "no
noise" degrades naturally to "harmonic only".

## `HiFiGanStage::apply_tension` (harmonic branch)

Applies Rd tension to the harmonic branch (waveform domain, before mel analysis).

Steps:

1. Sample the **source f0** and **target f0** for the whole harmonic on the frame grid of
   `crate::rd_tension::HOP`.
2. Hand them to `crate::rd_tension::RdTension::apply`: STFT, per-frame Rd fit, reshape by
   tension, ISTFT.
3. If tension is inactive or there is no source f0, return the input **unchanged** (no
   transform).

Time bases of source and target f0:

- Source f0 comes from `cc.clip_midi` (the FCPE analysis of the **source file**, resampled onto
  the timeline frame grid by `playback_rate`).
- Target f0 comes from `cc.pitch_edit` (the user's edited target pitch), falling back to the
  source pitch where there is no edit.
- The PCM the processor receives is at the **source rate**, so sample `i` corresponds to the
  absolute timeline time `seg_start_sec + i / sample_rate / playback_rate` (same mapping as the
  chunking of `nsf_hifigan_onnx`).

The Rd gain must land on the harmonics of the **target pitch** (so the timbre is right after
pitch shifting), while harmonic peaks are located with the **source f0**. Both are required, which
is why the function takes both curves.

Parameters: `harmonic` is the harmonic branch separated by HNSEP (same sample rate as the input);
`cc` the processor context (`clip_midi` / `pitch_edit` / time base); `tension_curve` tension
(-100..100), no processing when `None` or all 0.

Unvoiced frames (source f0 <= 0) do not take part; frames with zero tension are skipped; neither
introduces artefacts.

## Growl

The whole signal gets one high-pass + LFO + interpolation pass, then a per-sample intensity
envelope mixes dry and wet. `apply_growl_mono` must not be called per block: every block would
reset the filter and interpolation state, the 50 ms seams would turn into extra mechanical
tremolo, and short blocks would change the actual timbre.
