# nsf_hifigan_onnx/model.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/model.rs`

Per-thread `NsfHifiganOnnx` instance: model I/O, batching and EP-hang recovery.

## `runtime.rs` and `host_runtime.rs`

`model.rs` knows the shapes and the batching; a runtime only turns inputs into an output.
`runtime.rs` is the ONNX Runtime session with its leases and hang recovery. Without the `onnx`
feature `host_runtime.rs` takes its place and passes the run to the host
([host_inference.md](../host_inference.md)). Chunking, mel stretch and crossfades are the same code
in both builds.

## `load_into_tls_cache`

The two kinds of failure take different paths: epoch invalidation clears only Ok entries, so
caching a Busy as an Err would leave this thread without a session until it dies. "Lease busy"
answers "cannot build right now", not "cannot be built". Typing it as [`SessionBuildError`] makes
this criterion hold at compile time instead of string matching.
