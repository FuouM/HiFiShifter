# model_paths.rs

Source: `backend/hifishifter-kernel/src/model_paths.rs`

Locations of the ONNX model files. The registries are process-wide and write-once: the host
registers paths at startup and the kernel reads them when it uses a model.

## Why this lives in the kernel

The vocoder and FCPE both live on the kernel side and load their models by path at startup,
but "where the models are installed" is something only the host knows: a packaged app looks in
`resource_dir`, development looks in the working directory, and a future plugin has yet another
rule. So the kernel only offers one write-once registry that the host fills at startup. The
kernel then needs neither Tauri's `path()` nor any directory layout known at compile time.
