# vocoder_ort_session/smoke_test.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session/smoke_test.rs`

The first-inference smoke test of GPU sessions: probe shapes per role and the per-EP timeouts.

## `VOCODER_SMOKE_FRAMES`

The mel frame count of the vocoder smoke probe is **equal to the production inference length**
(`CHUNK_MAX_FRAMES_DEFAULT` = 512 frames, about 5.9 s @ hop 512 / 44.1 kHz).

Why it must equal the production length and not "the larger the safer": the probe only needs to
prove that "this EP can run one inference at a real shape", so the best length is the one actually
used in production. It is **necessarily legal** (every render chunk is that large) and has the
lowest cost.

The value used to be 4096. That was a leftover from the **old** chunking scheme (before
`RENDER_PIPELINE_VERSION` v6, 47.6 s per chunk) and was not changed when chunking dropped to 512.
The consequence was not "a little more time" but judging a **working device as hung**: the smoke
test asked the GPU to synthesize 47.6 s of audio in one go, 8 times more than any inference in
production. Measured (`pc_nsf_hifigan.onnx`, Intel UHD Graphics, device_id=1): the 4096-frame probe
did not return within 10 s, was judged "first inference hung", and `disable_directml` turned off
DirectML for the **whole process**, so the RTX 3050 on the same machine was never tried and the
DirectML branch of the benchmark silently degraded to CPU.

The coupling to the production chunk length is pinned by `vocoder_smoke_probe_matches_the_render_chunk`
in `nsf_hifigan_onnx`.

## `PITCH_SMOKE_FRAMES`

Unlike the vocoder, FCPE has no "production chunk length" to align with (it analyses the whole
segment), and 4096 frames returned in 3.4 s on an integrated GPU machine and was never misjudged.
No measured evidence supports tightening it, and changing it would only add unverified risk, so the
original value is kept.

## `smoke_probe_frames`

Why not the same value for all dynamic axes: the HNSEP mask-only model input is
`[batch, 2, 1025, n_frames]`; applying 4096 to **every** dynamic axis would make the probe tensor
`[1, 2, 1025, 4096]`, **32 MB**, while the old waveform-domain model needed only 16 KB (2000 times
less). The smoke test only needs to prove that "the EP can run one inference", not a real batch.

The values must satisfy each model's divisibility constraint on the frame axis: HNSEP requires
`n_frames % 32 == 0`.

Why gated by target: the whole family of smoke helpers only serves builds **with a GPU backend**
(Windows DirectML / WebGPU on linux-x86_64 and macos-aarch64). On targets without a GPU backend
(such as linux-aarch64) they are dead code, and without gating they would produce `never used`
warnings in CI. `test` is in the set too: the frame-count convention is pinned by unit tests on any
target.

## `SMOKE_TEST_TIMEOUT`

A healthy first inference takes only 0.15 to 1.7 s (including DML shader compilation); a timeout
means the EP is no longer usable in this process. The value must be **far below** the freeze a user
can tolerate: after a device switch (for example CPU -> GPU), a newly created DirectML session
sometimes hangs on first inference (observed: the smoke test never returns after the session was
created successfully), and the smoke test is inside the build path, so the timeout directly decides
how long "render progress is stuck at 0%" lasts. The old value of 60 s (and 120 s accumulated by the
strict and fallback attempts) made users think the app was permanently frozen (measured: the user
force-killed the app after 20 s).

## `smoke_test_timeout`

CoreML's MLProgram first inference includes graph compilation and can take tens of seconds even on
a healthy path, so it must stay loose; the healthy first inference of DirectML / WebGPU is in the
seconds range, so a hang must be detected quickly.

## `smoke_test_gpu_session`

Never join the inference thread (a historical fatal defect, located to the exact place): the thread
can end once it has sent the result and the session through the channel, and the caller gets all
the data without joining. But the **exit cleanup** of ORT / DirectML inference threads (TLS,
thread-local allocators, per-thread D3D12 state) was measured to hang occasionally. Once joined, the
build thread would block forever in the exit cleanup and thereby hold the global session build lock
forever: building of other modules, every clip of the render pass and even shutdown cleanup would
all freeze (the log shows render progress stuck at 0%, and neither the smoke timeout nor the disable
log appears, because the thread never reached the timeout branch). The thread handle is dropped
(detached) here and its exit is handled by the OS; even if the exit cleanup hangs, only a useless
thread is leaked (the session has been handed to the caller).
