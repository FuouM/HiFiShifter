# vocoder_ort_session.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session.rs`

The shared ONNX Runtime session builder with one consistent optimization policy for the three
ONNX models (NSF-HiFiGAN, FCPE, HNSEP): execution provider registration, smoke tests, the global
single-flight build lease, DirectML bad-device bookkeeping, and diagnostic budgets.

The module is split by concern; the public surface (`crate::vocoder_ort_session::*`) is unchanged:

| Submodule | Pages |
| --- | --- |
| `ep_registry` | [ep_registry.md](vocoder_ort_session/ep_registry.md): disable latches, runtime EP / DirectML device overrides, EP choice per role |
| `build_lease` | [build_lease.md](vocoder_ort_session/build_lease.md): the global build lease, diagnostic runs, prewarm verdicts |
| `session_build` | [session_build.md](vocoder_ort_session/session_build.md): build entry points, CPU / WebGPU / CoreML builders, thread budgets, GPU diagnostics |
| `smoke_test` | [smoke_test.md](vocoder_ort_session/smoke_test.md): probe shapes and timeouts of the first-inference smoke test |
| `dml` | [dml.md](vocoder_ort_session/dml.md): DirectML device selection and session creation |

The shared pieces that used to sit next to the builder (ORT environment init, the shared session
slot, model lookup) live in [`ort`](ort.md).
