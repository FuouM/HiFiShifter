# ort/shared_session.rs

Source: `backend/hifishifter-kernel/src/ort/shared_session.rs`

`SharedSession<T>` is the process-wide session slot of one ONNX model. It replaces the three
copies of "get or init the shared session" that lived in `nsf_hifigan_onnx`, `hnsep_onnx` and
`fcpe_onnx`. `get_or_build(build)` takes a closure that does all per-model work (ORT init, path
resolution, HNSEP / NSF digest checks, `set_active_ep`, the session itself).

## Build flow

1. **Fast path**: clone the existing `Arc` under the container lock and return.
2. **Build lease**: take the global single-flight lease (`acquire_session_build_lock`, bounded
   wait of 20 s). One session build (creation + smoke test) at a time, process-wide: DirectML
   device creation and the first inference must not run concurrently with other DML work, or the
   driver hangs. A hang is bounded by the smoke-test timeout (the holder keeps the lease for at
   most one `SMOKE_TEST_TIMEOUT`, DirectML 10 s, after which DirectML is disabled and waiters
   continue on CPU). On timeout the load returns `Err` (`SessionBuildError::Busy`): that clip
   fails but the render pass keeps advancing.
3. **Double check**: a second arrival for the same model waits for the lease and reuses the
   result another thread built meanwhile.
4. **Build, at most 3 times**: read the EP settings generation, run the closure, read the
   generation again. When the user switched device during the build, the result is stale: it is
   discarded and rebuilt. After 3 stale builds the load fails with
   `inference device kept changing during session build`.
5. **Write back** under the container lock. If another thread installed a session meanwhile, that
   one is returned and the new one is dropped (no needless swap, no repeated smoke test).

## Why the container lock is never held across a build

Session builds take seconds (DirectML shader precompilation, CoreML graph compilation) and can
hang on driver problems. The old implementation built under the container lock, so during a
build the device switch (`update_ort_ep`), other render threads and even shutdown cleanup all got
stuck (measured: after a device switch render progress stayed at 0% forever, and exit logged
`could not acquire SHARED_SESSION lock at shutdown`). The container lock only swaps the `Arc`.

Discipline: while holding the build lease, never take a model's container lock for long; the
container lock stays at microsecond scale.

## Poison policy

Kept per model, as it was before the extraction:

| Model | Policy | Behavior on a poisoned container lock |
| --- | --- | --- |
| FCPE | `PoisonPolicy::Error` | the load fails with `SHARED_SESSION lock poisoned: ...` |
| NSF-HiFiGAN | `PoisonPolicy::Error` | same |
| HNSEP | `PoisonPolicy::Recover` | the guard is taken over (`lock_or_recover`) |

`reset()` (device switch) and `drop_at_shutdown()` never fail on poison: `reset` skips a poisoned
lock, `drop_at_shutdown` keeps trying `try_lock` for about 500 ms and then gives up with an error
log, so a thread stuck inside the lock cannot block app exit.

## Tests

`ort/shared_session/tests.rs` pins the protocol with a fake builder and an injected lease and EP
generation: concurrent callers produce exactly one build; a generation change mid-build discards
and rebuilds; a device that keeps changing fails after three builds and installs nothing; a drop
during a build neither blocks nor loses the finished build; build errors and a busy lease
propagate; the poison policy decides between error and recovery.
