# nsf_hifigan_onnx.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx.rs`

Real NSF-HiFiGAN model, mel analysis and bounded neural chunking. HNSEP is still processed
whole by its own module (it contains a bidirectional LSTM whose backward state depends on the
whole sequence, so it is never chunked).

## Module map

- `config.rs`: `config.json` and model path resolution.
- `session.rs`: shared ORT session, active EP, model identity, EP switching ([session](nsf_hifigan_onnx/session.md)).
- `run.rs`: timeout-contained session runs ([run](nsf_hifigan_onnx/run.md)).
- `dsp.rs`: reflect pad, Hann window, Slaney filterbank, resampling.
- `mel.rs`: keyShift mel analysis and formant curve ([mel](nsf_hifigan_onnx/mel.md)).
- `model.rs`: per-thread instance and batching ([model](nsf_hifigan_onnx/model.md)).
- `prewarm.rs`: prewarm, availability, diagnostics ([prewarm](nsf_hifigan_onnx/prewarm.md)).
- `chunking.rs`: bounded chunked inference ([chunking](nsf_hifigan_onnx/chunking.md)).
- `mel_stretch.rs`: mel-domain time stretch.
- `benchmark.rs`: benchmark and smoke run ([benchmark](nsf_hifigan_onnx/benchmark.md)).
