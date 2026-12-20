# vocoder_ort_session/session_build.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session/session_build.rs`

Session construction: the build entry points, the CPU builder, thread budgets and GPU diagnostics.

## `build_ort_session_with_ep`

Same as `build_ort_session`, but with an **explicit** EP, and no process-level setting changed.

Why it must exist: the benchmark needs to build three kinds of sessions: CPU / each GPU candidate /
DirectML. The previous approach changed the **process-level** `RUNTIME_EP_OVERRIDE` at the start of
each section (the old `EpOverrideGuard`), and that setter advances `EP_SETTINGS_GENERATION`: a
session the render side was building at that time would be judged stale and retried, and during
playback the whole chain might be rebuilt. One benchmark changes it 6 times, so the chance of a
collision is not small. Passing the EP as an argument has no such problem: a diagnostic only affects
the few sessions it builds itself.

## `build_diagnostic_session`

Builds a **diagnostic** session: the EP is given explicitly and the process-level DirectML disable
latch is **ignored**.

Why it must be able to ignore the latch: `build_ort_session_with_ep` honors the bookkeeping "the
first inference timed out on this device". The render path needs that, otherwise every playback
would pay the timeout again. But the **whole point** of the benchmark is to answer "does this card
really work"; if it is also blocked by the latch, the user only sees "DirectML available / failed"
and the reason is hidden in another process state.

Measured (inside the VST plugin): at load time the integrated GPU's first inference timed out -> the
latch was set -> the DirectML branch of the benchmark silently got a CPU session (log line
`DirectML session created in 85ms (ep=cpu)`), then `ep == "directml"` was false, the whole section
was skipped and **no error message was left**.

After a diagnostic run succeeds, the caller should undo the latch with `enable_directml`, so the
user does not need to restart the app.

## `build_session_inner`

`bypass_disable_latch` is only set to true by `build_diagnostic_session`: the render path must
honor the bookkeeping "this device hung before", while the diagnostic path must be able to
re-verify it.

Why the strict failure is not logged at ERROR: it is the result of a **policy attempt**, not a
failure. Strict mode requires that the whole graph can be placed on DirectML, and as long as the
graph contains one CPU-only node it is necessarily rejected: that is the expected shape, and the
fallback build right after usually succeeds. Recording it with ERROR writes "failed, then succeeded
immediately" into the ERROR channel: whoever searches ERROR in the field sees a record that needs no
action at all, while the real failure is the one logged below it.

## `DIAGNOSTIC_THREAD_CAP`

Why it is needed: benchmarks and prewarm run real inference. Using the render-level budget
(`cores/2`, 8 to 16 threads on multi-core machines) would squeeze the real-time audio thread out of
any time slice, and the user would hear dropouts and pops.

Why a process-level static instead of an argument: the thread budget is read at the very bottom of
four builders (`cpu_intra_threads`); passing it all the way down would change four layers of
signatures. And it **only has a value in one narrow time window** (the lifetime of
`DiagnosticBudget`). No new **render** session is built during diagnostics: render sessions are
already built and reused at prewarm / first use, so this window is safe.

## `DiagnosticBudget`

Why not "restore the old value on leave": startup prewarm is entered concurrently by three threads
each spawned by one model (fcpe / hnsep / nsf), and the lease starts **before** the session build
lease is obtained, so two scopes necessarily overlap. The old implementation recorded `previous`
and restored it unconditionally in `Drop`: A.enter(prev=0), B.enter(prev=2), A drops first and
restores 0, B drops later and restores **2**: from then on the process-level cap stays at 2, and
every later session rebuild (device switch, EP change, first fallback) gets its CPU intra threads
clamped to 2, making render inference 3 to 4 times slower on multi-core machines until restart
(review round 5, P2-1). Counting + "the last one out turns off the light" makes overlap structurally
safe.

## `cpu_memory_reuse`

The size of whole-clip HNSEP varies with the material length, so the CPU arena / pattern would
retain a huge intermediate block for the whole segment. Other models keep the original reuse policy;
ort-tract on Intel macOS does not touch the native-ORT-only configuration.

## `build_cpu_session_with_memory_reuse`

Checked against ort-rc.13 `ep/cpu.rs`: only an explicit registration of CPU(false) calls
`DisableCpuMemArena`. The default CPU without registering any EP still has the arena enabled;
turning off only memory_pattern cannot release that large cache. The ORT operator profile is
enabled only by explicit diagnostics; the regular app / plugin produce no ORT operator logs and the
path is provided by an isolated probe.

## Provider availability log wording

There are three wordings because on WSL the code used to just **not list** WebGPU, so the log only
had "CPUExecutionProvider", and the user could not distinguish "not compiled in", "compiled in but
skipped" and "compiled in but the probe failed", whose next steps are completely different (change
the build / change the machine / check the driver). Only the log distinguishes the tiers, and the
content of `available_providers` is **not changed**: it is the list read by the UI and the
diagnostic bundle, and putting a parenthesised explanation into it would force every consumer to
parse it again.

## `diagnose_gpu`

Both fields must be values **actually in effect**, not defaults. `selected_ep` used to take
`env_ep_choice()` (reading only the environment variable, the UI settings did not take part at all),
and `gpu_device_id` used to be hard-coded to `0`. So the plugin log said `device 0` (the discrete
GPU) while the session was actually built on `device 1` (the integrated GPU): when troubleshooting
"why the GPU did not run", the two numbers contradicted each other and only misled people.
