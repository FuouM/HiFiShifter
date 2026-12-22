# loudnessGeometryWarp.ts

Source: `frontend/src/components/layout/pianoRoll/loudnessGeometryWarp.ts`

**Loudness time-domain mapping** during drags (moves the "pre-press" baseline / curves to the "current" position).

## Problem

The parameter editor's waveform multiplier is `volume(t) × dyn gain(t)`, and `dyn gain(t) = target level(t) / original-sound level baseline(t)`. The baseline is a **function of clip geometry**: moving a clip from 0s to 3s shifts the baseline of the same material from frames `[0, 200)` to `[600, 800)`.

During a timeline drag the geometry is only updated optimistically in Redux (not written to the backend), while the loudness snapshot is refetched only after commit (`paramsEpoch` increments). So throughout the gesture it is "old-position baseline × new-position peak": the loud-segment height jumps around, and quiet segments are flattened by "fade-out with no content" or magnified into full-height plateaus. This is the user-reported "the waveform is badly wrong during dragging and only recovers on release".

## Core of this module: **source coordinates**, not timeline ranges

The previous version expressed the mapping as an affine resampling "old timeline range → new timeline range". It could express moving and stretching, but not Slip (source window shift) nor extend/trim (content reveal); moreover, when applying a stretch it used the backend `resample_curve` convention `(oldLen−1)/(newLen−1)` rather than the **audio content consumption** convention — the two coincide only under Alt-stretch.

The backend truth is in `pitch_analysis::curve::assemble_nonloop_pitch_from_window`:

```text
src_f = win_start_frame_f + i · rate      // i = timeline frame index within the clip
```

That is, **which piece of material a timeline frame plays is determined only by the "consumption anchor, start, rate", and is independent of how long the clip is**. Write `srcF(f) = anchorF + (f − startF) · rate` (frame domain; a negative rate = reverse playback). We want the timeline frames `f` / `g` of the same piece of material under the new and old geometry:

```text
srcF_old(g) = srcF_new(f)
⟹ g(f) = startF_old + ( anchorF_new − anchorF_old + (f − startF_new)·rate_new ) / rate_old
```

This one affine formula **expresses four gestures exactly at once**, and "extend/trim ⟹ identity" is **derived**:

| Gesture        | Geometry change                        | Result after substitution                                 |
| -------------- | -------------------------------------- | --------------------------------------------------------- |
| Move           | only `startF` changes                  | `g(f) = f − Δ`, rigid translation                         |
| Slip           | only `anchorF` changes                 | `g(f) = f + Δ/anchor`, rigid translation                  |
| Stretch/shrink | `rate` changes (source span unchanged) | affine scaling, defined throughout                        |
| Extend/trim    | `anchorF` and `startF` change together | **`g(f) ≡ f`** — the content position did not move at all |

The last row is exactly the root cause of the user-reported "extend/trim looks like stretch/shrink": the old model treated any change of `lengthSec` as time scaling, whereas the physical truth is "reveal/hide".

## User curves use a different convention (consistent with the backend commit path)

The backend moves user-drawn curves only on **move** (`move_clips` carrying param lines) and **stretch** (`stretch_linked_params`); **trim / Slip / gain / fade / snap offset never** move the curves. So the curve mapping is produced per gesture class: move → the same translation affine; stretch → `resample_curve`'s `(oldLen−1)/(newLen−1)` (a verbatim mirror of the backend); everything else → identity.

## Approximation boundaries (known and acceptable)

- The baseline is a curve after **energy-domain fusion** (`sqrt(Σ(levelᵢ×gainᵢ)²)`); the frontend has only the fused result and no per-clip components, so the mapping is applied per clip to the **whole curve**. Exact for a single clip; when multiple clips overlap in the new interval it cannot be decomposed and is approximate (heights are slightly off at staggered peaks, corrected by the authoritative snapshot on release).
- **Loop wrap-around**: the consumption function has `floor_mod`, but the affine mapping remains **exact** — the `g` solved by the affine makes the **unwrapped** source positions of `srcOld(g)` and `srcNew(f)` equal, while `rem_euclid` is applied to the same value; the baseline is a periodic function of source position (period D), so the modulo-equivalent solution gives the same baseline value. There are three prerequisites, none optional: the anchor and direction are consistent with the backend (forward uses `source_start`, reverse uses `min(source_end, D)` with negative direction, see `resolveClipConsumption`); **the anchor difference is taken by phase** (the minimal residue of `mod n`, otherwise crossing a media endpoint would be off by a whole period); and **the mapped value is folded back by period** into the old range (otherwise out-of-range frames would be misjudged as "unknown"). For the latter two see the segment construction of `createLoudnessGeometryWarp` and `mapBaselineFrame`. Only **when the media duration D is unknown** does it degrade to the forward-playback affine approximation.
- Fade changes only affect the threshold of "whether the frame counts toward energy" (backend `fade_weight_at > 0`), not the level position; ignored.
