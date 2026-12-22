# vocoder_ort_session/dml.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session/dml.rs`

DirectML specifics: device selection, session creation with a timeout and the provider probe.

## `dml_creation_timeout`

ORT's `commit_from_file` has no timeout API, and after a device switch the commit itself was
observed to hang when rebuilding a DirectML session (not only the smoke test phase). After the
timeout the creation is abandoned and the caller falls back, so a hung commit never holds the global
single-flight lock forever.

CoreML is the GPU backend on macOS and does not use this path; its first-inference timeout is
relaxed separately to 60 seconds by `smoke_test_timeout`.

## `resolve_dml_device_id`

Device indices belong to **this process**, they are not identities. The step-1 runtime override is
resolved by `dml_device_index_for_key` from the **stable PCI identity** (`vendor:device`, see
`dml_adapters::DmlAdapterInfo::stable_key`). What we get here is this process's current DXGI index.
Measured: within the same minute the indices in the app process and in the VEGAS plugin process
were swapped, so persisting an index would make "the same setting" point at two different cards in
the two processes.

## `effective_dml_device_id`

Why it is needed: diagnostics / benchmarks must report "which card was actually used". The old
implementation hard-coded `gpu_device_id` to 0, so the log always showed device 0 (the discrete GPU)
while the session was actually built on device 1 (the integrated GPU): the two numbers contradicted
each other and only misled troubleshooting.

## `dml_device_index_for_key`

Resolves the persisted **stable device identity** (`vendor:device`) into this process's DXGI index.

Why it must be resolved at this layer: the settings store the PCI identity (see
`crate::dml_adapters::DmlAdapterInfo::stable_key`), while DirectML's `with_device_id` only
understands this process's adapter index. The conversion between the two can **only** be done after
enumeration, and must be done once per process: measured, within the same minute the standalone app
process and the VEGAS plugin process had swapped indices: `1` is the RTX 3050 in the app and the
Intel UHD in the plugin.

When not found (graphics card swapped / eGPU unplugged) it returns `None` and logs a line, and the
caller falls back to auto detection (the one with the largest VRAM).

## `create_dml_session`

`SessionBuilder` is not Send (it holds raw pointers internally and cannot be configured on the main
thread and then handed over), so configuration must be done in the same helper thread as creation.
Measured: when a DML session is rebuilt after a device switch the commit can hang; without a
timeout fallback it would hold the global single-flight lock forever and render progress would be
stuck at 0% forever.

Dimension overrides apply to the vocoder only: both overrides depend on the **dimension names
exported by the model**:

- `with_dimension_override("batch", 1)` matches by dimension **name**;
- `with_dimension_override_by_denotation("time", 4096)` matches by denotation.

NSF-HiFiGAN / FCPE use `batch` / `time`, while the HNSEP mask-only model uses `batch_size` /
`n_frames` (verified by measurement): for HNSEP both are **no-ops**: no error, but no dimension is
pinned either and DML still uses generic kernels. This does not cause a failure, but it must not be
left in place pretending to be "optimized": more dangerous is that **if HNSEP's dimension is ever
renamed to `time` in the future**, 4096 would be taken as the spectrogram frame count and applied to
a 4-D input of shape `[batch, 2, 1025, n_frames]`; that would pin the implicit `time` dimension (if
one exists) to 4096, unrelated to HNSEP's `n_frames % 32 == 0` requirement and to the real frame
count, a silent semantic mismatch. So it is explicitly gated by role: only the vocoder / pitch
detector pin `time`.
