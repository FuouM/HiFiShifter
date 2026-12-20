# entry.rs

Source: `backend/hifishifter-clap/src/entry.rs`

The CLAP module entry: descriptor, factory, instance lifecycle and extension dispatch.

## Two levels of ARA entry

The entry-level factory table is `crate::ara::entry_extension`, the instance-level extension is
`crate::ara::get_extension`; behind both is the shared binder of VST3. The descriptor therefore
declares `ara:supported`: only then does a host that discovers by the finalised ARACLAP.h protocol
ask the entry for the factory and the instance for the extension and bind.

Why `ara:required` is not declared: without an ARA host the plugin is still a usable ordinary effect
(Capture form). `required` would make those hosts refuse to load it, which would turn "supports ARA"
into "only does ARA".

## REAPER's discovery path is **not** supported

REAPER 6.71+ neither queries the entry-level ARA factory nor checks `ara:supported`; right after
`plugin->init` it queries the instance directly for the 2022 private draft ID
`com.celemony.ara.plugin_extension.draft/1`. The host implementation of that draft crashes in its
own code when real rendering is needed (`reaper.exe+0x5a677`, see the module notes of
`crate::ara`), so `crate::ara::get_extension` does **not answer** it: the CLAP plugin in REAPER runs
stably in Capture form, and the VST3 form is used when ARA is needed. `ara:supported` serves only
hosts that discover by the finalised ARACLAP.h protocol.

### The `ara:supported` feature in `DESCRIPTOR`

Why this one is kept: ARACLAP.h says a host using the finalised protocol looks at the descriptor's
`ara:supported` first, then queries the entry-level factory and the instance-level extension. The
REAPER 6.71+ path is the earlier private draft: it reads neither this feature nor the entry-level
factory, and the host defect on that path makes a safe answer impossible (see `crate::ara`). So what
is declared here is "ARA supported under the finalised protocol", not "REAPER's CLAP ARA works".

## `RETIRED`

The **head** (tombstone) of the `clap_plugin_t` of destroyed instances.

Why it cannot be freed with the instance: `clap_host.request_callback` is **asynchronous**. The
`on_main_thread` that the host queued on the main thread may be delivered after `plugin.destroy`
(CLAP has no "cancel request" interface). The callback carries the `clap_plugin_t*`; if the head
were already freed, reading `plugin_data` would be a use-after-free, and the crash site would be in
the host, looking unrelated to us.

On destroy, `plugin_data` is now cleared and the head is moved here: a late callback reads an empty
instance and returns. The cost is one head per destroyed instance (`size_of::<clap_plugin_t>()`,
about 100 bytes) until the module unloads (`entry.deinit`), when everything is freed together; by
then the host has destroyed all instances per the contract.

Why addresses and not `Box`: `Vec<Box<T>>` triggers `clippy::vec_box` ("already on the heap"), and
`Vec<*mut T>` is not `Send` (cannot go into a `static`). The address is the only representation
between the two that is both accurate and passes the lint: ownership stays in the `Box`, which is
rebuilt once from the address in `entry.deinit`.

## `entry_init`

- Why the format tag is registered first: the format tag is the only basis on which the shared layer
  decides "who am I": the log line prefix, the log file name (`plugin-clap-<host>.log`) and the
  session header are all derived from it. Registering later would hang the earliest lines under the
  default VST3 file name, which is how the logs of the two formats once got mixed.
- Why the resource root and process state come before log initialisation:
  `initialize_process_state` runs the one-time layout migration of the user directory, whose
  criterion is "never merge when old and new roots both exist". Log initialisation first creates
  `<local root>\logs`, so installing the logger first would leave the old directory's logs in place
  forever. VST3's entry order (`ensure_layout_v2_once` then `diagnostics::init`) is exactly this
  order; CLAP used to be the reverse, so the two formats got different user-directory results from
  the same host action.
- Why the logger is installed in the shared layer: there is one file-logger implementation (format,
  session header, rotation, level, panic hook). The CLAP shell only adds an optional host-forwarding
  sink (see `log_host::install`).
- Why the same line as VST3 is printed: it is the only evidence separating "the host only scanned
  me" from "the host really uses me"; CLAP sessions used to have no module-level record at all, so a
  bug report could not confirm version and target platform. The content is produced by the shared
  layer and is byte-identical in both formats (the prefix is set by `set_log_tag`).
- Why no empty hook is registered here any more: `set_layout_migration_hook` is a process-level
  `OnceLock`; an empty hook would block VST3's real one, and CLAP-only users would never migrate.
  Both shells now register the same function pointer (see
  `hifishifter_plugin::initialize_process_state`, called above after the resource root is in
  place). Model registration is the same step as VST3's module entry: calling early is idempotent,
  calling late lets a session that "exports without ever opening a window" hit "models
  unavailable" first.
- Why the ARA runtime is also built here: VST3's module entry (`GetPluginFactory`) builds it; a late
  build only moves the failure to the first `get_factory`, by which time the host is already
  waiting for a table.

## `entry_deinit`

Why the shared unload sequence is called: the window class and the WebView2 callbacks point into
the code pages of this module; if the host's subsequent `FreeLibrary` really unloads it, the next
window message is a wild jump. The shared sequence also waits for slow-lane tasks to drain; they
hold code pages of this module too. VST3's `ExitDll` calls the same function.

Tombstones are released here: the CLAP contract requires the host to destroy all instances before
`deinit`, so no `on_main_thread` is delivered to them afterwards (see `RETIRED`). Early log lines
still held in the buffer during the grace period are flushed: the buffer only lands when "the next
record arrives", so a session where the host exits without logging again would lose them wholesale.

## `Instance`

All mutable state of one CLAP instance.

### `Instance::audio`

The audio time state (sample rate / render mode / observed transport). Never a process-level static:
several instances in the same host process would overwrite each other.

### `Instance::owner`

The extension ownership of this instance: document binding, renderer allocation, capture store and
editor session all hang here.

Why every instance has one and not only ARA instances: it is the only carrier of the **shared
semantics**: capture observation, output arbitration, edit session, parameters and timeline all live
on `ExtensionOwner`. CLAP used to build it only for ARA instances, so the Capture form needed a
separate stack (`CaptureHost` + `RenderEngine`), and the same command behaved differently in the two
forms.

### Instance lease

Why it must be held: `live_owners()` looks only at this table; an instance without a lease does not
exist for the host-side heartbeat, the editor link or the diagnostic readings. VST3 holds the same
thing in the component's `route` field.

### `Instance::timer_id`

The timer id registered with `clap.timer-support`; `u32::MAX` = not attached.

Why one per instance: the host calls `on_timer` per instance; a shared id would let one instance's
tick drive another instance's heartbeat, and they may be on different threads / documents.

## `create_plugin`

- Why the host identity is resolved before the first log line: the host segment of the log file name
  is decided by it. Resolving later would write the earliest lines into `plugin-clap-unknown.log` and
  the logging system would then rename and recreate, leaving two files and two session headers for
  one session. VST3 resolves in component construction; this aligns with it (the criterion itself is
  the shared `resolve_host_identity`).
- Why one line is logged per instance created: "how many instances the host created for one ARA
  document" is the **only** external reading of whether the host's ARA implementation is complete.
  ARACLAP.h specifies that one `clap_plugin` instance carries one set of roles, so several roles need
  several instances. When the host creates only one but demands several roles, the field is left with
  just two outcomes, "no clips" or "host crash", and this line is the only evidence that tells them
  apart.
- The host reports its own name and version in `clap_host_t` (the CLAP contract requires both fields
  to be non-null). This is the only honest host-identity source on the CLAP side: VST3 uses
  `IHostApplication`, both end in `ExtensionOwner::host_app_name`, with identical readers and
  criteria (and never a branch on the name).

## `clap_host_string`

Reads a host-provided CLAP string; null or non-UTF-8 is always `None`.

Why no `unwrap`: these fields are written by the host process. A bad pointer must not crash the
plugin during scanning; identity is only a diagnostic fact and the plugin works without it.

## `plugin_init`

Why only this one path: the host identity (and the host segment of the log file name) is decided
solely by the process evidence chain of the shared `resolve_host_identity`, the same criterion as
VST3. The `clap_host_t.name` was already handed in `create_plugin` to
`ExtensionOwner::note_host_self_report` as a diagnostic fact; calling `note_host_application` here
again would create two renaming sources, one reporting "probe" and one "unknown", the log file would
be recreated repeatedly and the session headers would pile up.

Why the tick is attached in `init` and not in `activate`: it is the only driver for "editor commands
must return to the host main thread" (the pump of `host::marshal`), and the editor can be opened on
an **inactive** instance (opening the FX window while the host is stopped is the norm). VST3's REAPER
timer is likewise attached when the host adapter is built, not at `setActive`.

Without `timer-support`: it hangs itself through `request_callback`: ask once, then ask for the next
one at the end of each `on_main_thread`. Without this, `on_main_thread` would never be called on such
hosts (the host only calls back after a request).

## `plugin_destroy`

Why the early return is required: the head is now a tombstone (see `RETIRED`). A second `destroy`
doing `Box::from_raw` again would enqueue the same memory twice, which is a double free at release.

If the host did not call `gui.destroy` first per the contract, the window and the link must disappear
with the instance: a window class left in an unloaded module makes the next window message a wild
jump. Component termination stops the session actor and the prepare workers (they hold strong
references to the owner and would not exit until the mailbox thread is closed), through the same
method as VST3's terminate.

Why only the instance is freed and the head kept: see `RETIRED`: a late `on_main_thread` must be able
to read "this instance is gone" safely, not step on freed memory.

## `plugin_activate`

- Why the accepted domain equals VST3's: it is the shared constant (`SUPPORTED_SAMPLE_RATE`); the
  same project must get the same conclusion in both formats. CLAP used to check only "finite and
  greater than 0", so 4 kHz / 400 kHz was accepted in CLAP and refused in VST3.
- Why the per-block maximum is recorded too: it is the `maxSamplesPerBlock` of the diagnostic bundle
  ("the block limit declared by the host"), and VST3 records the same reading in `setupProcessing`.
  Without it the field is always 0 in CLAP sessions and nobody can read what the host declared when
  investigating "abnormal block length".
- Sample rate, capture render infrastructure and offline intent follow the same shared sequence as
  VST3's `setupProcessing` (see `ExtensionOwner::setup_processing`); CLAP has no separate setup
  callback, so `activate` carries all three.
- The activation sequence (resume suspended preview / clear the previous geometry / active resync) is
  the same method as VST3's `setActive(true)`; the ARA binding window also closes here. The host-side
  tick is already attached in `plugin.init`.

## `plugin_deactivate`

The tick lives and dies with the instance (it is unregistered only at `plugin.destroy`): the host may
merely deactivate temporarily while the editor window stays open.

## `stop_processing` / `reset_processing`

The stop sequence (final pass, freeze the host clock, clear the stream geometry) is the same method
as VST3's `setProcessing(false)`.

`reset` in `clap/plugin.h` means "drop state that would survive across `process` calls"; the host
calls it around relocation, loop wrap and offline segmentation. The only thing this plugin keeps
across blocks is the session boundary (stream geometry / per-stream play position / rung latch /
capture clock), through the same atomic sequence as `processing_stopped`.

## Test-only panic injection

Exists only in test builds: makes `plugin_process_body` panic on the audio-thread path to verify the
outer `catch_unwind` -> `audio_stats::note_panic` layering. Why `thread_local`: cargo test cases run
in parallel on different threads, and a process-level `AtomicBool` would inject the panic into every
other `process` case of the same process.

## `plugin_process`

The host audio callback: **only** panic containment, slow-block metering and result-code mapping.

Why the guard must be at this layer: this callback is called by the **host audio thread**, and a
panic crossing the `extern` boundary is UB and takes the whole DAW session with it;
`check-ffi-guards.py` enforces this per entry. Same layering as VST3's `audio_process`: the outer
`catch_unwind` only writes shared atomics (`audio_stats::note_panic`) and **does not log**, because the
audio thread must not write files or contend for the log lock
(`realtime_callbacks_do_not_enter_the_file_logger`). The inner body does not wrap `guard_ffi` again:
it catches internally, so the outer layer would never see the panic and the count would stay 0.

### `InProcessGuard`

The RAII guard of the `in_process` re-entry flag.

Why RAII is required: a panic in the inner body propagates through here to the outer `catch_unwind`
(by design: the `audio_stats::note_panic` count depends on it). The old implementation only did
`store(false)` on the normal path, so one panic left the flag stuck at true, every later block was
refused as a "concurrent call", the instance stayed silent until destroyed and rebuilt, and no
diagnostic could tell "panicked once" from "really concurrent". `Drop` also runs on unwind, which
closes this path. The test injection point must come after `swap(true)` so that the panic passes
through the guard's `Drop` and the regression test really covers "the flag is cleared after a panic".

## `plugin_process_body`

Why the whole path exists in one place: capture observation, phase decision, gating and snapshot
output are all in `ExtensionOwner::process_audio` (VST3 calls the same method). The shell only
translates buffer and transport and maps the outcome to the CLAP return code, so the two formats
cannot diverge on "what should this block sound like", nor can the two **forms** (ARA / Capture).

Why `NotReady` also counts as a failure: it appears only on offline streams (the snapshot is not
ready yet). VST3 answers `kResultFalse` for the same outcome so that the host knows the frame is
unusable; the CLAP error code means exactly "the output must be discarded". Returning success would
make the host bake silence in **as a product**, a data-correctness failure and not a diagnosable
degradation.

## `on_main_thread`

The host returns control to the main thread through `clap_host.request_callback`: exactly the thread
the "delivery pump + host-side periodic work" needs. The content is **the same implementation** as
VST3's host tick.

Why another request is made here: a host without `clap.timer-support` does not come back by itself;
re-requesting at the end of each callback is what connects "periodic work on the host main thread".
With a timer it is not requested again (that route is more stable and needs no re-queueing).
