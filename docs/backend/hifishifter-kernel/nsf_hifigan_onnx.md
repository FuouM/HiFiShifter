# nsf_hifigan_onnx.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx.rs`

Real NSF-HiFiGAN model, mel analysis and bounded neural chunking. HNSEP is still processed
whole by its own module (it contains a bidirectional LSTM whose backward state depends on the
whole sequence, so it is never chunked).

## `run_session_batch_once`

The batch path needs the same timeout as the single path (see `run_model`). Equal-length batches
(CPU / Linux WebGPU / macOS CoreML dynamic-batch sessions) run on exactly the execution
providers the repository has repeatedly recorded as "hanging at the driver level". The old
implementation did `session.lock()` + `run(...)` directly on the calling thread: once it hung,
the render thread blocked forever, the `Arc<Mutex<Session>>` stayed held (single inferences of
other threads queued on the same lock) and the cancel flag was useless; only killing the
process helped. The protection of the single path must cover the batch path as well.

## `model_digest_cached`

The digest cannot simply reuse `cache_identity`: that takes the identity of an already built
session, which requires loading the ONNX model first (hundreds of milliseconds and it occupies
the inference device), while the whole-clip render key must be computed on command/snapshot
build paths where building a session synchronously is explicitly forbidden (see
`infer_pitch_edit_mono_mel_stretch`). This function only reads the model file for blake3 and
builds no session. Reading all weights once is an acceptable cost and the result corresponds
strictly to the file content: replacing the model file on disk invalidates it. A missing or
unreadable file yields `None`, and render keys then omit the model identity (as before the field
existed: only extra misses, never false hits).

## `get_or_init_shared_session`

Key constraint of the build flow: the container lock is never held across a build. Session
builds take seconds (DirectML shader precompilation, CoreML graph compilation) and can hang on
driver problems. The old implementation built under the container lock, so during a build the
device switch (`update_ort_ep`), other render threads and even shutdown cleanup all got stuck
(measured: after a device switch render progress stayed at 0% forever, and exit logged
`could not acquire SHARED_SESSION lock at shutdown`).

Correct flow: quick check under the container lock, release it, build under the global build
lock (serialized with FCPE / HNSEP builds, so concurrent D3D12 initialization cannot deadlock at
the driver level), write back under the container lock. The EP settings generation is compared
before and after the build: when the user switches device again meanwhile, the stale result is
discarded and rebuilt with the current settings (up to 3 times). D3D12/DML creation is
serialized inside the builder by `session_build_lock`; the smoke test runs outside the creation
lock.

The global single-flight lock allows one session build at a time (creation + smoke test as a
whole), because DirectML device creation and the first inference must not run concurrently with
other DML operations (both hang at the driver level, see `ort_session::session_build_lock`). A
second arrival of the same module waits and reuses the result through the double check, so one
module is never built concurrently. A hang is bounded by the smoke-test timeout: the holder
holds the lock for at most one `SMOKE_TEST_TIMEOUT` (DirectML 10 s), after which DirectML is
disabled and waiters continue on CPU. The wait itself is bounded (20 s): on timeout it returns
`Err`, this session load fails, the clip fails but the pass keeps advancing.

## Session identity

The overlap length must be part of the identity: it decides the chunk start grid
(`step = chunk - overlap`) and therefore which span of mel each cache entry covers. Without it a
new grid would share keys with old-grid entries; the cache still stores raw chunk output
(unwindowed) but the interval the key points to would differ, so a hit would be misaligned.

## `update_ort_ep`

After a device switch an async prewarm rebuilds the session in the background with the new EP.
The build can take seconds (DML shader precompilation / CoreML graph compilation) or fail on
driver problems; prewarm moves it off the render hot path, the render thread only waits for the
build lock (and after the double check reuses the prewarm result). Failures are only logged and
the next render request retries the build. A test process must not leave a stray build thread
(see `async_session_prewarm_enabled`).

## `ShiftPlan`

The window length always equals the FFT length (`win_size_new == n_fft_new`), the contract of
OpenUtau `PitchAdjustableMelSpectrogram` (both come from `round(2048 * factor)`). The equality
also makes the frame count independent of keyShift: `padded_len = n + win_new - hop` and
`frames = 1 + (padded_len - nfft_new) / hop = 1 + (n - hop) / hop`, where `factor` cancels when
`win_new == nfft_new`. If the two differed the frame count would vary with the curve and the mel
and f0 time axes could not be aligned.

## `quantize_key_shift`

Quantization is needed because a continuous curve would produce a different `n_fft` per frame
and rebuild FFT plans per frame. It bounds the plan count to a constant (the step count) and is
done in the keyShift domain rather than the `n_fft` domain, so one step always maps to the same
`n_fft`.

## `CHUNK_MAX_FRAMES_DEFAULT`

512 frames (about 5.9 s @ hop=512, sr=44100). The value affects both cold render throughput and
the amount re-rendered after an edit. Measured (60 s clip, CoreML, after prewarm, with curves
hashed per chunk interval, see `compute_param_hash`):

| chunk size | cold render | after editing 1 s of tension |
| --- | --- | --- |
| 4096 frames (47.6 s) | 36.9 ms | 996.6 ms |
| **512 frames (5.9 s)** | **36.3 ms** | **283.8 ms** |
| 256 frames (2.97 s) | 36.9 ms | 3156.6 ms |

The cold render at 512 equals 4096 (within noise) while edit latency drops to about 1/3.5.
Going lower (256) degrades sharply: too many chunks, the fixed per-chunk cost and the share of
residual chunks rise and eat the gain. So 512 is the measured sweet spot.

The output changes (invalidated by version): the chunk size decides the chunk positions and thus
the waveform. The measured difference is purely phase/time-shift: magnitude-spectrum cosine
similarity 1.000000, per-chunk RMS ratio 1.002-1.008, residual after best time-shift alignment
0.25 of the original RMS; timbre and energy are unchanged but PCM differs sample by sample.
`RENDER_PIPELINE_VERSION` was bumped (v6) so the disk cache is invalidated as a whole.

HNSEP is unrelated: it contains a bidirectional LSTM whose backward state depends on the whole
sequence, so it stays whole-sequence inference. This constant applies to HiFiGAN only.

## `CHUNK_OVERLAP_FRAMES_DEFAULT`

32 frames (about 0.37 s @ hop=512, sr=44100). The model's time-axis semantics are global (f0
source excitation is generated from accumulated phase, see the note on `run_model_batch`), so
slicing per chunk inevitably leaves phase/transient discontinuities at chunk boundaries. That is
inherent to chunked inference and cannot be removed, so it must be buried: neighbors overlap and
are cross-faded in the overlap region, with the seam in the middle of the fade zone.

The old implementation overwrote with `copy_from_slice` (neither overlap nor fade), giving a hard
seam every `512 * 512 / 44100 ~ 5.945 s`: exactly the "noise about every 6 s". A 0.37 s fade is
enough to turn the interference from the phase difference into an inaudible slow transition and
adds only `32 / 512 ~ 6%` inference. Too small a value (such as 8 frames) squeezes the
interference into a very short window and still sounds like a wobble. Override with
`HIFISHIFTER_ONNX_OVERLAP_FRAMES`; 0 returns to the old hard concatenation (for A/B and
fallback).

## `infer_pitch_edit_chunked_optimized`

Differences from the old second-level chunking: the mel is extracted once and sliced by frame
(not extracted per chunk), frame-level `chunk_max_frames()` is used, neighbors overlap by
`chunk_overlap_frames()` frames with an equal-power cross-fade, and a chunk-level cache callback
re-renders only dirty chunks when parameters change.

Why fading and not "make the jump smaller": the time-axis semantics are global, so per-chunk
slicing necessarily leaves discontinuities at boundaries; this is inherent and can only be
buried. The old direct overwrite gave a hard seam every about 5.945 s. With
`chunk_overlap_frames() == 0` it degrades to the old overwrite (sample-exact) for A/B and
fallback. The output changes: the overlap changes the chunk start grid and thus the PCM, so
`RENDER_PIPELINE_VERSION` was bumped (v9) to invalidate the disk cache as a whole.

The cache holds raw chunk output (unwindowed): the cross-fade happens at assembly, so cache
semantics are decoupled from the overlap length. The chunk start grid still depends on it, so
`cache_identity()` mixes it in, otherwise old and new grids would share keys. Hit waveforms are
read-only during assembly, so the callback hands out an `Arc` and the caller's cache shares one
body with the assembler (the hit path costs only a reference count).

Why the time window goes to the callbacks in seconds (a real bug existed): mel frame indices are
model-domain (`hop`/`model_sr`, 512/44100 here) while the caller's cache keys and curve slices
use output-sample-rate frame numbers. A caller converting with `mel_start * 512` itself would add
a model-domain offset to an output-domain start. The two are equal only at 44100 output and
misalign by `sr/44100` (about 8%) at common device rates such as 48000, so the tail of a chunk is
rendered but outside its own hash window and editing there hits a stale chunk. The window is
therefore computed in seconds by this function (the only place knowing `hop`, `model_sr` and
`start_sec`), and callers only do `seconds * output rate`, ruling out unit confusion.

## `model_files_present`

"Optimistic" should only cover "not tried yet", never "the file is simply not there". When the
package misses the weights (see `bundle.resources` in `tauri.conf.json` and
`scripts/checks/check-model-bundle.py`) session building necessarily fails, while `is_available()`
returns true until prewarm gives a verdict, so the UI keeps showing "editable" and the user draws
a whole pitch line only to get silence at render time, with a single `model not found` line in
the log.

Why hits are cached and misses are not: a hit is a final state (weights do not appear and
disappear within a process), so caching it makes the hot path one atomic read; a miss is probed
again each time, so a user who adds the model directory in settings recovers without a restart
(see the user-supplied directory of `model_store`).

## `load_into_tls_cache`

The two kinds of failure take different paths: epoch invalidation clears only Ok entries, so
caching a Busy as an Err would leave this thread without a session until it dies. "Lease busy"
answers "cannot build right now", not "cannot be built". Typing it as [`SessionBuildError`] makes
this criterion hold at compile time instead of string matching.

## `ensure_background_prewarm`

The measured cost of a session build on a GPU device was about 4 s of blocked startup during
which the frontend could not interact; hence it must never happen on the UI thread / frontend init
command / engine worker / snapshot building.

## `is_available`

See `model_files_present`: that one failure cannot get better by trying again, and continuing to
report availability would only push the failure onto the user (silence after drawing).

## `HiFiGanBenchmark::dml_error`

Before this field, a failed DirectML branch left nothing: the session silently degraded to CPU,
the result only had `dml_median_ms: None`, the UI showed "GPU (DirectML) failed" and the log had
no reason; the user could only guess. The DirectML device index is not hard-coded to 0 any more:
the device is decided by settings / auto-detection (`resolve_dml_device_id`), and a hard-coded 0
would print `device 0` while actually running on the integrated GPU device 1, contradicting the
rest of the log.

## `run_benchmark_smoke`

The full benchmark's decision space (CPU vs GPU vs DirectML) is always empty on Android / iOS
(CPU is the only provider): 5 rounds of 13.8 s would only conclude "use CPU", at the cost of an
80 s wait, a hot device and a flooded log. The short run is kept not to measure speed but to
prove that the model in this package really infers on this machine, the only conclusion a
diagnostic bundle needs, available within a second.

## `run_benchmark`

Mute at the start: during diagnostics the realtime path has no time-slice guarantee, so the only
honest approach is to mute without stopping the clock (see `hifishifter_kernel::diagnostics_busy`).
The build lease is held for the whole run because the test builds CPU / each GPU candidate /
DirectML sessions in a row and runs 5 real rounds on each; the kernel records two fatal
concurrencies (building DML sessions concurrently, building while another session infers) that
hang at the driver level, and previously this relied on "there is only one command thread". Once
it moved to a separate thread (the plugin's slow lane) it must close the window itself.

Only a one-line summary is logged: the full environment detail (providers / NVML / DML adapters /
environment variables) already exists structured in the diagnostic bundle's `benchmark.json`;
writing it back line by line once turned one benchmark into a dozen Warn lines that pushed the
startup scene out of the rotated logs.

The DirectML branch uses the diagnostic entry rather than `build_ort_session_with_ep`, because
the latter respects the process-wide DirectML disable bookkeeping: when the integrated GPU
(device 1) timed out on its first inference at plugin load, bookkeeping was set and the benchmark
silently got a CPU session (log "DirectML session created in 85ms (ep=cpu)"), after which
`ep == "directml"` was false and the whole branch was skipped without a reason. The whole point
of a benchmark is to answer "does this card work", so it must be able to retry.

## `time_session_runs`

The warm-up round needs a heartbeat as well: the heartbeat exists so that the "no progress
duration" read by the preemption criterion never exceeds the threshold, and the warm-up round is
the longest gap between adjacent heartbeats (the first inference can take up to one round
timeout); missing it would tell others "this holder is stuck".
