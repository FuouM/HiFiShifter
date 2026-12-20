# vocoder_ort_session.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session.rs`

The shared ONNX Runtime session builder with one consistent optimization policy for the three
ONNX models (NSF-HiFiGAN, FCPE, HNSEP): execution provider registration, smoke tests, the global
single-flight build lease, DirectML bad-device bookkeeping, and diagnostic budgets.

## `VOCODER_SMOKE_FRAMES`

The mel frame count of the vocoder smoke probe is **equal to the production inference length**
(`CHUNK_MAX_FRAMES_DEFAULT` = 512 frames, about 5.9 s @ hop 512 / 44.1 kHz).

Why it must equal the production length and not "the larger the safer": the probe only needs to
prove that "this EP can run one inference at a real shape", so the best length is the one actually
used in production. It is **necessarily legal** (every render chunk is that large) and has the
lowest cost.

The value used to be 4096. That was a leftover from the **old** chunking scheme (before
`RENDER_PIPELINE_VERSION` v6, 47.6 s per chunk) and was not changed when chunking dropped to 512.
The consequence was not "a little more time" but judging a **working device as hung**: the smoke
test asked the GPU to synthesize 47.6 s of audio in one go, 8 times more than any inference in
production. Measured (`pc_nsf_hifigan.onnx`, Intel UHD Graphics, device_id=1): the 4096-frame probe
did not return within 10 s, was judged "first inference hung", and `disable_directml` turned off
DirectML for the **whole process**, so the RTX 3050 on the same machine was never tried and the
DirectML branch of the benchmark silently degraded to CPU.

The coupling to the production chunk length is pinned by `vocoder_smoke_probe_matches_the_render_chunk`
in `nsf_hifigan_onnx`.

## `PITCH_SMOKE_FRAMES`

Unlike the vocoder, FCPE has no "production chunk length" to align with (it analyses the whole
segment), and 4096 frames returned in 3.4 s on an integrated GPU machine and was never misjudged.
No measured evidence supports tightening it, and changing it would only add unverified risk, so the
original value is kept.

## `smoke_probe_frames`

Why not the same value for all dynamic axes: the HNSEP mask-only model input is
`[batch, 2, 1025, n_frames]`; applying 4096 to **every** dynamic axis would make the probe tensor
`[1, 2, 1025, 4096]`, **32 MB**, while the old waveform-domain model needed only 16 KB (2000 times
less). The smoke test only needs to prove that "the EP can run one inference", not a real batch.

The values must satisfy each model's divisibility constraint on the frame axis: HNSEP requires
`n_frames % 32 == 0`.

Why gated by target: the whole family of smoke helpers only serves builds **with a GPU backend**
(Windows DirectML / WebGPU on linux-x86_64 and macos-aarch64). On targets without a GPU backend
(such as linux-aarch64) they are dead code, and without gating they would produce `never used`
warnings in CI. `test` is in the set too: the frame-count convention is pinned by unit tests on any
target.

## `SMOKE_TEST_TIMEOUT`

A healthy first inference takes only 0.15 to 1.7 s (including DML shader compilation); a timeout
means the EP is no longer usable in this process. The value must be **far below** the freeze a user
can tolerate: after a device switch (for example CPU -> GPU), a newly created DirectML session
sometimes hangs on first inference (observed: the smoke test never returns after the session was
created successfully), and the smoke test is inside the build path, so the timeout directly decides
how long "render progress is stuck at 0%" lasts. The old value of 60 s (and 120 s accumulated by the
strict and fallback attempts) made users think the app was permanently frozen (measured: the user
force-killed the app after 20 s).

## `smoke_test_timeout`

CoreML's MLProgram first inference includes graph compilation and can take tens of seconds even on
a healthy path, so it must stay loose; the healthy first inference of DirectML / WebGPU is in the
seconds range, so a hang must be detected quickly.

## `dml_creation_timeout`

ORT's `commit_from_file` has no timeout API, and after a device switch the commit itself was
observed to hang when rebuilding a DirectML session (not only the smoke test phase). After the
timeout the creation is abandoned and the caller falls back, so a hung commit never holds the global
single-flight lock forever.

CoreML is the GPU backend on macOS and does not use this path; its first-inference timeout is
relaxed separately to 60 seconds by `smoke_test_timeout`.

## `DmlDisableState`

Bookkeeping of "bad" DirectML devices.

Why per **device** and not per process: DirectML's `device_id` is the DXGI adapter index; one
machine usually has both a discrete GPU (0) and an integrated one (1). The old implementation used
one `AtomicBool` to escalate "the first inference timed out on one device" to "never use DirectML
again in this process": one timeout on the integrated GPU also disabled the discrete GPU, and **the
benchmark is exactly the tool to tell the two apart**. Measured: after the integrated GPU timed
out, the DirectML branch of the benchmark silently degraded to CPU, and the user saw "DirectML
available / failed" without a single line of reason in the log.

Rules: `devices` holds adapter indices known to hang / time out on that device; `all` is the
whole-process disable when the device cannot be determined (DXGI enumeration failed, only DML2 auto
selection).

## `disable_directml`

Trigger scenario: the first inference hangs when a DirectML session is rebuilt after a device
switch. Without this, the strict and the fallback attempts each wait for a timeout, and the warm-up
of the other models (FCPE/HNSEP) also queues behind the global build lock, freezing the whole ORT
chain. After disabling, one timeout (<= 10 s) converges and rendering continues on CPU.

The non-Windows no-op exists because the "dispatch by active_ep after a timeout" in
`nsf_hifigan_onnx` is a **cross-platform** match that must be able to name `disable_directml`; if it
were implemented only for Windows the whole kernel would not compile on Linux / macOS (that is how
the Unix build of clap went red).

## `enable_directml`

Why it must be undoable: the old implementation could only "restart the app and retry". The user
had just seen in the benchmark that the device finishes a round in 300 ms, yet rendering was still
kept on CPU by the latch until the next launch.

## `EP_SETTINGS_GENERATION`

A session build takes seconds; if the user switches device again during the build, the result is a
stale session for the old EP / old device. A builder reads this value once before and once after
the build to detect and discard stale results (see each module's `get_or_init_shared_session`).

## `ASYNC_SESSION_PREWARM`

Process-wide switch of async session prewarming (default on).

Why it exists: three implementations of `update_ort_ep` each rebuild ONNX sessions on **detached**
threads (seconds; longer on the first run of a GPU EP). In the product that is worth it: it moves
the seconds-long build out of the render / analysis hot path. But **test processes must not have
it**: on Windows libtest calls `ExitProcess` directly after the run and there is no usable
shutdown hook, so the process is torn down while a prewarm thread is in the middle of building a
session. Measured: the plugin test binary exited with an access-violation code even though every
case passed; the crashing thread name caught by the VEH was `ort-session-prewarm-vocoder` and the
fault address always fell inside this exe; with prewarming off, the same set of cases exited cleanly
5 times in a row. The session itself is still built **lazily** on first real use, so no coverage is
lost.

## `async_session_prewarm_enabled`

All test processes of this crate turn it off (see `ASYNC_SESSION_PREWARM`): there is no shutdown
hook at the end of a test process, and the prewarm thread would be torn down in the middle of
building a session. The hosts (plugin / vst3 / clap) each call `set_async_session_prewarm(false)`
explicitly. The kernel's own test binary has no such init point, so any case that goes through the
apply path (for example the one in `ui_settings_apply` that verifies "the setting really reaches the
process-wide unit") also releases a few build threads. They compete for the global build lease of
`vocoder_ort_session`, and the 5-second budget of the lease cases is exactly consumed by one DML
session build, showing up as a random failure of "the lease must be available when idle".

Turning it off loses no coverage: the session is still built lazily on first real use.

## `BUILD_LEASE` (global session build single-flight)

Why a global single-flight is required: DirectML's D3D12 device creation and first inference cannot
run concurrently with other DML operations. Measured: two fatal concurrencies both hang at the
driver level (render progress stuck at 0% forever):

1. two threads creating a DML session concurrently;
2. one session running its first inference (smoke test) while another thread creates a new session.

At startup the build / smoke test of the three models is done sequentially and has never hung; the
single flight reproduces that safe pattern. A hang is bounded by the smoke test timeout
(SMOKE_TEST_TIMEOUT, 10 s for DirectML): after the timeout `disable_directml` makes later builds
go to CPU immediately, and a thread waiting for this lock waits at most one timeout period (it is
not stuck forever).

Discipline: while holding this lock you must **never** lock a module's session container (the
holding time of the container lock must stay at the microsecond level). Per-module flow: quick
check under the container lock (released at once) -> build + smoke test under this lock -> write
back under the container lock.

Session build lease: holder ticket (0 = idle). The high bits of the ticket are the acquisition
time (Unix milliseconds).

Why not a `Mutex`: there are measured cases where a build thread **hangs forever** (ORT / DirectML
hangs at the driver level and no timeout can interrupt it). Once a `Mutex` is held by such a thread,
session building and rendering threads of the whole app block forever, which shows up as render
progress stuck at 0%. A lease-style lock lets later requests **preempt** after the holder is far
past its lease and log it, so the app can always recover.

## `LEASE_STEAL_AFTER`

Why it must be an upper bound of "worst build + slowest single round": the heartbeat is only
called between inference rounds (including warm-up rounds), and between two adjacent heartbeats
there may be: strict build 10 s + smoke test 10 s + fallback build 10 s + smoke test 10 s + slowest
single inference round 120 s. A threshold below this interval would judge a "slow but alive"
holder dead, and a wrong preemption leads to exactly the driver-level hang this lock guards
against. 240 s leaves twice the margin.

## `process_start`

Tickets are only meaningful inside this process and are never persisted, so a monotonic clock is
used instead of Unix time: a forward system clock jump (NTP) would inflate the "holding duration"
past the preemption threshold and wrongly preempt a healthy holder, and a wrong preemption leads to
exactly the driver-level hang this lock guards against.

## `LEASE_HELD`

The **ticket** held by this thread (0 = none), the re-entrancy criterion.

Why store a ticket and not a bool: the lease can be preempted. If it only recorded "I once held it",
this thread would still be recorded as the lock holder after being preempted, a nested acquire
would get an unprotected empty guard and go build a session directly, reopening the two fatal
concurrencies. Only a ticket can detect "my lease is no longer in my hands" and honestly compete
again on the normal path.

Why it must be re-entrant: a diagnostic run now holds the lease for the **whole** run (see
`begin_diagnostic_run`) and calls the build path inside it. If it were not re-entrant, the nested
`acquire_session_build_lock` would see "the lease is taken" (the holder being itself) and fail after
waiting out the timeout: pure self-deadlock.

## `SessionBuildLease::heartbeat`

Why it is needed: the preemption threshold `LEASE_STEAL_AFTER` wants to answer "how long since the
holder made progress", but it reads the **acquisition time**, so a **legitimate but slow** holder
(benchmarks were measured at 31 to 134 seconds) would be judged stuck at the threshold and
preempted. The consequence of preemption is the very reason this lock exists: two threads creating
a DML session concurrently, or creating a session while another one is running inference, both hang
at the driver level. With heartbeats, "running long" and "stuck" are really distinguishable.

## `SessionBuildError`

Why a type and not a string: prewarm (`prewarm_verdict`) and the thread-local cache of nsf both
need to distinguish "cannot build **now**" from "cannot be built at all": the former is not booked
and may be retried, the latter makes the whole render chain skip. The previous implementation
classified by a **substring** of the error text (matching "session build lock busy") and was
stopped by the structured-error gate of `check-ffi-guards.py`: protocol semantics of this
repository must travel in structured form (see the header note of
`scripts/checks/baseline-error-contains.txt`); strings are only for display.

## `acquire_session_build_lock`

Bounded acquisition of the global session build lease (used by each module's
`get_or_init_shared_session`):

- while waiting it logs a warning every 5 s (the log can directly point to "stuck on the session
  build lock");
- after `timeout` it returns `SessionBuildError::Busy`; the caller's session load fails, so that
  clip fails and the **render pass keeps advancing** (instead of the whole chain stalling), and the
  next request retries;
- a holder that has not released after `LEASE_STEAL_AFTER` is **preempted** (ERROR log), so the app
  never permanently loses its ability to render because of one stuck build.

Re-entry: if this thread already holds the lease, return a non-releasing empty guard and never wait
for ourselves. But the TLS stores the **ticket**: if the lease was already taken by someone else (it
does not match our ticket), the record must be cleared honestly and the normal path competed on; a
bool criterion would hand out an unprotected empty guard here.

Preemption: after a successful preemption this thread is the new holder and must hand out the
guard. If it did `continue` here instead of `return`, the next round would see the ticket it just
wrote itself, `CAS(0, ..)` would never succeed again and waiters would only wait out the timeout and
fail, while the lease sat on an ownerless ticket (the original holder cannot release it and the
preemptor did not get a guard); every later session build would fail until the process restarts.

If the CAS fails (it was just released / taken by someone else), fall to the timeout check and the
50 ms sleep below, and retry in the next round with the latest state.

## `DiagnosticRun`

A diagnostic run owns the session build **for its whole window** (building the session + all timed
inference).

Why it must be held for the whole window and not only while building the session: this module has
already written down the two fatal concurrencies (see `BUILD_LEASE`): two threads creating a DML
session concurrently, or another thread creating a session while one session is running its first
inference, **both hang at the driver level**. The benchmark hits both: it takes no lease while
building its own sessions, nor while running inference. It used to run on the "command thread" and
was happened to be protected by that single thread; once it moves to an independent thread (the
plugin's slow lane), this window turns from "a few milliseconds, occasionally" into "31 seconds,
certainly". So the precondition of "moving the long task away" is to close the window first.

## `begin_diagnostic_run`

Why it fails when it cannot get the lease instead of queueing: a diagnostic is an action the user
triggers actively and it comes with its own "running" indicator. If another diagnostic is already
running, making the second one silently wait for two minutes is worse than telling the user
directly that "one is already running".

## `prewarm_verdict`

Which prewarm failures do **not** amount to a conclusion of "the model is unavailable".

Why it must exist: prewarm caches its result in each module's `PREWARM`, and
`is_available() == false` makes the render chain **skip entirely** until restart. So "the user
happens to start a benchmark before prewarm finishes" would become a permanent outage: prewarm waits
for the lease until the 20 second timeout -> caches Err -> the model is judged unavailable. These
two kinds of failure answer "cannot build **now**", not "cannot be built at all", so they are not
booked and the next attempt is allowed.

Why only "lease busy" counts: a diagnostic run now holds the build lease for the whole run (see
`DiagnosticRun`), so prewarm may time out waiting on it. The criterion is a type match, no longer a
string: the classification holds at compile time and rewording no longer affects the decision.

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

## `smoke_test_gpu_session`

Never join the inference thread (a historical fatal defect, located to the exact place): the thread
can end once it has sent the result and the session through the channel, and the caller gets all
the data without joining. But the **exit cleanup** of ORT / DirectML inference threads (TLS,
thread-local allocators, per-thread D3D12 state) was measured to hang occasionally. Once joined, the
build thread would block forever in the exit cleanup and thereby hold the global session build lock
forever: building of other modules, every clip of the render pass and even shutdown cleanup would
all freeze (the log shows render progress stuck at 0%, and neither the smoke timeout nor the disable
log appears, because the thread never reached the timeout branch). The thread handle is dropped
(detached) here and its exit is handled by the OS; even if the exit cleanup hangs, only a useless
thread is leaked (the session has been handed to the caller).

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
