# fcpe_onnx.rs

Source: `backend/hifishifter-kernel/src/fcpe_onnx.rs`

FCPE pitch analysis through ONNX Runtime.

What does not need ONNX Runtime (mel input, decoding the output, fitting it to the analysis frames)
is in `fcpe_dsp.rs`, which `fcpe_onnx_stub.rs` uses as well when the host runs the model
([host_inference.md](host_inference.md)).

## Session pool (`fcpe_onnx/session_pool.rs`)

- The capacity is 1 by default: the App and the plug-in share one session, and a second caller
  waits for it to come back.
- `scope_session_pool(n)` raises the capacity while its guard lives (at most 4: more sessions cost
  more GPU memory than they buy in throughput). Headless batch workers use it to run inference in
  parallel; dropping the guard restores the previous limit.
- Every session remembers the execution provider generation it was built for. A session whose
  generation is stale is dropped when it is taken or returned, so a device switch never reuses an
  old session.
- The pool lock is never held across a session build, which can take seconds.
