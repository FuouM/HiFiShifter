# mixdown.rs

Source: `backend/hifishifter-kernel/src/mixdown.rs`

Offline timeline mixdown. The file entry (`render_mixdown_interleaved`) stays independent of
the host; the host entry (`render_mixdown_with_pcm`) consumes only explicitly authorized PCM
and never opens a source identity as a file path.

`mixdown.rs` holds the public entries, `render_mixdown_internal` (the per-clip loop) and the
summary log. The stages live in `mixdown/`; the public paths (`crate::mixdown::X`) are re-exported
from the parent.

| Module | Role |
| --- | --- |
| `options.rs` | `MixdownOptions`, `MixdownResult`, `MixdownCacheStats`, `ProgressCallback` |
| `progress.rs` | encode/mix phase split, progress throttle, per-clip progress |
| `gain.rs` | track gains, automation and DYN curve sampling |
| `resample.rs` | linear resample, frame reversal, loop tiling |
| `source.rs` | source read geometry, `MixdownPcm`, host PCM validation |
| `plan.rs` | `ClipPlan`: per-clip resolved parameters shared by pre-pass and loop |
| `decode.rs` | per-mix decode cache (file entry) and host source resolution |
| `segment.rs` | source slice / loop tiling, resample, channel mode, formant, time-stretch |
| `pitch_stage.rs` | whole-clip render cache reuse/backfill, pitch edit, breath mix-in |
| `pitch_report.rs` | `PitchEditApplicationReport`: what happened to the requested pitch edits |
| `mix_clip.rs` | curves, fades and the frame loop into the output buffer |
| `host_pcm.rs` | host PCM identity hash, DSP single-flight, host pitch processor |
| `file_output.rs` | `render_mixdown_to_file{,_with_pcm}`: downmix and chunked encode |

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
