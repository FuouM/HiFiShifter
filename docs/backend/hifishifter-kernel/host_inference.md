# host_inference.rs

Source: `backend/hifishifter-kernel/src/host_inference.rs`

Neural models run by the host of the process, for builds without the `onnx` feature. The one such
host is the web page around the wasm module: ONNX Runtime can't be linked into wasm32-wasip1, and
the page has onnxruntime-web.

## Passes instead of a split pipeline

The kernel calls a model in the middle of synchronous code (chunkers, crossfades, renderer
chains), and the host can only answer asynchronously. Splitting each pipeline into "prepare",
"run" and "assemble" would mean a second version of the chunking code. Instead the work is
repeated:

1. A model run without a known result is recorded, and a placeholder of the right shape stands in.
2. The host runs everything in `pending()` and hands the outputs in with `supply()`.
3. The host starts the same work again. Known inputs get their outputs; new ones are recorded.
4. When a pass leaves nothing pending, its result is the result. `reset()` forgets the rest.

The first pass over a mix asks for all chunks at once, since no chunk depends on the output of
another. So the usual cost is one extra pass without the models, which is small next to the
inference.

## Rules

- A result counts only when `complete()` is true. Whatever writes a cache checks it first: a
  placeholder in a cache would stay there.
- The kernel's inputs must be the same in every pass. Nothing may depend on time or on a cache
  that the pass before has filled.
- `EPOCH` rises when a model is enabled, which drops the vocoder instances made before.
- HNSEP (breath separation) and GAME (note segmentation) are not part of it: they report
  unavailable, as in every build without `onnx`.
