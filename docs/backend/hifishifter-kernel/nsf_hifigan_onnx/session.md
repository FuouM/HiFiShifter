# nsf_hifigan_onnx/session.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/session.rs`

Shared vocoder ORT session, active EP tracking, model identity and EP switching.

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

The build flow (container lock never held across a build, global single-flight build lease,
double check, up to 3 rebuilds when the EP generation changes) is implemented once in
`SharedSession`; see [ort/shared_session.md](../ort/shared_session.md). NSF-HiFiGAN passes the
per-model work as the build closure: model/config digests before and after the build (a change
during the build is rejected), the session identity, and `set_active_ep`, which runs before the
generation check as it always did.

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
