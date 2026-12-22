# vocoder_ort_session/ep_registry.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session/ep_registry.rs`

Process-wide EP bookkeeping: the DirectML disable latch per device, the EP settings generation and the async prewarm switch.

## `DmlDisableState`

Bookkeeping of "bad" DirectML devices.

Why per **device** and not per process: DirectML's `device_id` is the DXGI adapter index; one
machine usually has both a discrete GPU (0) and an integrated one (1). The old implementation used
one `AtomicBool` to escalate "the first inference timed out on one device" to "never use DirectML
again in this process": one timeout on the integrated GPU also disabled the discrete GPU, and **the
benchmark is exactly the tool to tell the two apart**. Measured: after the integrated GPU timed
out, the DirectML branch of the benchmark silently degraded to CPU, and the user saw "DirectML
available / failed" without a single line of reason in the log.

Rules: `devices` holds adapter indices known to hang / time out on that device; `all` is the
whole-process disable when the device cannot be determined (DXGI enumeration failed, only DML2 auto
selection).

## `disable_directml`

Trigger scenario: the first inference hangs when a DirectML session is rebuilt after a device
switch. Without this, the strict and the fallback attempts each wait for a timeout, and the warm-up
of the other models (FCPE/HNSEP) also queues behind the global build lock, freezing the whole ORT
chain. After disabling, one timeout (<= 10 s) converges and rendering continues on CPU.

The non-Windows no-op exists because the "dispatch by active_ep after a timeout" in
`nsf_hifigan_onnx` is a **cross-platform** match that must be able to name `disable_directml`; if it
were implemented only for Windows the whole kernel would not compile on Linux / macOS (that is how
the Unix build of clap went red).

## `enable_directml`

Why it must be undoable: the old implementation could only "restart the app and retry". The user
had just seen in the benchmark that the device finishes a round in 300 ms, yet rendering was still
kept on CPU by the latch until the next launch.

## `EP_SETTINGS_GENERATION`

A session build takes seconds; if the user switches device again during the build, the result is a
stale session for the old EP / old device. A builder reads this value once before and once after
the build to detect and discard stale results (see each module's `get_or_init_shared_session`).

## `ASYNC_SESSION_PREWARM`

Process-wide switch of async session prewarming (default on).

Why it exists: three implementations of `update_ort_ep` each rebuild ONNX sessions on **detached**
threads (seconds; longer on the first run of a GPU EP). In the product that is worth it: it moves
the seconds-long build out of the render / analysis hot path. But **test processes must not have
it**: on Windows libtest calls `ExitProcess` directly after the run and there is no usable
shutdown hook, so the process is torn down while a prewarm thread is in the middle of building a
session. Measured: the plugin test binary exited with an access-violation code even though every
case passed; the crashing thread name caught by the VEH was `ort-session-prewarm-vocoder` and the
fault address always fell inside this exe; with prewarming off, the same set of cases exited cleanly
5 times in a row. The session itself is still built **lazily** on first real use, so no coverage is
lost.

## `async_session_prewarm_enabled`

All test processes of this crate turn it off (see `ASYNC_SESSION_PREWARM`): there is no shutdown
hook at the end of a test process, and the prewarm thread would be torn down in the middle of
building a session. The hosts (plugin / vst3 / clap) each call `set_async_session_prewarm(false)`
explicitly. The kernel's own test binary has no such init point, so any case that goes through the
apply path (for example the one in `ui_settings_apply` that verifies "the setting really reaches the
process-wide unit") also releases a few build threads. They compete for the global build lease of
`vocoder_ort_session`, and the 5-second budget of the lease cases is exactly consumed by one DML
session build, showing up as a random failure of "the lease must be available when idle".

Turning it off loses no coverage: the session is still built lazily on first real use.
