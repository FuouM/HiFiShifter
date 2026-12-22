# nsf_hifigan_onnx/benchmark.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/benchmark.rs`

Vocoder benchmark and smoke run across CPU, GPU and DirectML execution providers.

## `HiFiGanBenchmark::dml_error`

Before this field, a failed DirectML branch left nothing: the session silently degraded to CPU,
the result only had `dml_median_ms: None`, the UI showed "GPU (DirectML) failed" and the log had
no reason; the user could only guess. The DirectML device index is not hard-coded to 0 any more:
the device is decided by settings / auto-detection (`resolve_dml_device_id`), and a hard-coded 0
would print `device 0` while actually running on the integrated GPU device 1, contradicting the
rest of the log.

## `run_benchmark_smoke`

The full benchmark's decision space (CPU vs GPU vs DirectML) is always empty on Android / iOS
(CPU is the only provider): 5 rounds of 13.8 s would only conclude "use CPU", at the cost of an
80 s wait, a hot device and a flooded log. The short run is kept not to measure speed but to
prove that the model in this package really infers on this machine, the only conclusion a
diagnostic bundle needs, available within a second.

## `run_benchmark`

Mute at the start: during diagnostics the realtime path has no time-slice guarantee, so the only
honest approach is to mute without stopping the clock (see `hifishifter_kernel::diagnostics_busy`).
The build lease is held for the whole run because the test builds CPU / each GPU candidate /
DirectML sessions in a row and runs 5 real rounds on each; the kernel records two fatal
concurrencies (building DML sessions concurrently, building while another session infers) that
hang at the driver level, and previously this relied on "there is only one command thread". Once
it moved to a separate thread (the plugin's slow lane) it must close the window itself.

Only a one-line summary is logged: the full environment detail (providers / NVML / DML adapters /
environment variables) already exists structured in the diagnostic bundle's `benchmark.json`;
writing it back line by line once turned one benchmark into a dozen Warn lines that pushed the
startup scene out of the rotated logs.

The DirectML branch uses the diagnostic entry rather than `build_ort_session_with_ep`, because
the latter respects the process-wide DirectML disable bookkeeping: when the integrated GPU
(device 1) timed out on its first inference at plugin load, bookkeeping was set and the benchmark
silently got a CPU session (log "DirectML session created in 85ms (ep=cpu)"), after which
`ep == "directml"` was false and the whole branch was skipped without a reason. The whole point
of a benchmark is to answer "does this card work", so it must be able to retry.

## `time_session_runs`

The warm-up round needs a heartbeat as well: the heartbeat exists so that the "no progress
duration" read by the preemption criterion never exceeds the threshold, and the warm-up round is
the longest gap between adjacent heartbeats (the first inference can take up to one round
timeout); missing it would tell others "this holder is stuck".
