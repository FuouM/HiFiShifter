# vst3.rs

Source: `backend/hifishifter-vst3/src/vst3.rs`

The handwritten VST3 module ABI of HiFiShifter: the product-grade plugin shell (factory,
component / audio processor, edit controller, connection points).

After the host loads this cdylib there are two cases. A host with ARA support (REAPER and others)
pushes ARA objects to the document controller of `ara2-bridge` (see the counters in `model.rs`);
a host without it simply instantiates a regular VST3 plugin and takes the `capture` path. Both
paths share the factory and component implementation in this file. Render scheduling, snapshot
output and the editor lifecycle land in this file and in the `render/` and `editor/` modules.

## Why the vtables are handwritten instead of using `vst3-sys`

The cargo cache has no ready VST3 binding, and only a few interfaces are needed. Vtable slot
order, struct layout and calling convention are aligned item by item with the locked VST3 SDK
`v3.8.0_build_66` headers (`ipluginbase.h` / `ivstcomponent.h` / `ivstaudioprocessor.h` /
`funknown.h`). The ARA-side interfaces (`IMainFactory`, `IPlugInEntryPoint`,
`IPlugInEntryPoint2`) are not implemented here but forwarded to the C++ adapter of
`ara2-bridge-companion`, to avoid reimplementing the reference-counting semantics.

The ABI vocabulary (`TResult`, `K_*`, TUID layout, `iid_matches`) has one source, `vst3_abi` of the
shared layer: shared code such as `host/reaper`, `editor/routing` and `editor/gui/linux` consumes it
too, and the dependency direction (shell -> shared layer) means the vocabulary cannot live in this
module. This module keeps only the implementation of factory / component / processor / controller
and its own class IDs and interface IIDs.

## FFI guard comment (all host-called entries)

Every entry is called by the host; a panic crossing the boundary is an abort (host crash). It is
caught, converted into the entry's failure value (`K_RESULT_FALSE`, `K_NO_INTERFACE`, `0`, `0.0` or
a null pointer) and logged: the uniform discipline of all entries (`thread-model.md`).

## `CONTROLLER_STATE_MARKER`

Placeholder marker of the controller `getState`: the component has already written the full
document. Why one byte: it must be impossible to mistake for a real payload; the state container
starts with `HFS5` and the old v4 files with `{`, neither is an uppercase `C`. It is also small:
when the host stores both states in the project file, the cost of the second one drops from a full
document to one byte.

## `PROCESSOR_WORDS`, `CONTROLLER_WORDS`, `FACTORY_WORDS`

Identity words of the processor / controller / ARA factory (four 32-bit words, same shape as
`DECLARE_CLASS_IID` on the C++ side).

Why words and not bytes: the host writes class IDs into the project with the platform's own
textualization rules. Windows expands as COM/GUID (first word little endian, second and third words
split into little-endian u16), macOS / Linux expand word by word big endian with
`COM_COMPATIBLE=0`. The same bytes textualize to different strings on the two platforms, and the
host recognizes the string in the project; that is the root cause of "a project saved on macOS
loses the plugin when opened on Windows". Measured with REAPER 7.85 on the same RPP: Windows only
accepts `9C3A4F1700001E8B00004D02B7A13C6E`, and feeding back the macOS string
`174F3A9C00008B1E00004D02B7A13C6E` unchanged gives "effect unavailable"; changing only that string
and no other byte makes the same file load at once.

Why `platform_iid` and not "make both sides equal the macOS string": the criterion is "both
platforms textualize to the same string", which both `alternate_iid` and `platform_iid` layouts
satisfy; they differ only in which string it lands on:

- `platform_iid` (current choice): both sides land on `9C3A4F17...`, which is the string used by
  the live Windows product and existing projects. Windows bytes do not change at all: scanned
  caches, saved projects and every instance on user machines are unaffected;
- the other layout: both sides land on `174F3A9C...`, which only the 0.2.0 macOS build used.

The installed base is on Windows, so the former was chosen. macOS bytes change (`uid_guid` ->
`uid_be`), so 0.2.0 macOS projects no longer resolve; those projects can be fixed by changing one
text line with `scripts/migrate/vst3-identity.py` (replace `174F3A9C...` with `9C3A4F17...` in the
project), with no reinstall or rebuild of the plugin.

These three values can never change once published: they are written into host projects, and
changing them makes every existing instance unrecognizable (shown as "plugin missing"). The project
is still in development (never distributed), so this round also renamed the probe-era names; any
later change must be treated as a breaking change.

## `IID_IPLUGIN_FACTORY3`

`IPluginFactory3` (`ipluginbase.h`). It adds only `getClassInfoUnicode` over `IPluginFactory2`, but
Steinberg's own hosts (Cubase / Nuendo) query it actively: the measured log line
`factory queryInterface miss iid=ABA2554523C1574E9B12291036878931` is this one. We used to answer
`K_NO_INTERFACE`, which tells the host "this factory has none of the interface versions you know".

## `IID_IPROCESS_CONTEXT_REQUIREMENTS`

`Vst::IProcessContextRequirements` (`ivstaudioprocessor.h`, since VST 3.7).

Why this IID is required and not a nicety: the SDK text says "To get accurate process context
information (Vst::ProcessContext), it is now required to implement this interface and return the
desired bit mask of flags which your audio effect needs. If you do not implement this interface,
you may not get any information at all of the process function!" The plugin used to never implement
it while depending on `kPlaying` and `projectTimeSamples` of `ProcessContext`, which bets that the
host sends something we did not declare. SDKs before 3.7 always sent everything, so the old
behaviour "happened to work" on old hosts.

## `log_query_interface_miss`

Records one "query missed", at most one per interface every 10 seconds.

Why rate limited: the host queries every interface it knows in batches (Cubase has dozens in one
session), and logging all of them would drown the useful lines. The first one is still logged: the
list of missed interfaces is first-hand evidence of "what the host wants to use" (for example
Cubase querying `IPluginFactory3` and missing it); repeats go to the kernel rate limiter, which
folds them into `[throttled] N message(s) suppressed`, so no information is lost, only repeated.

Why bucketed per interface: misses on different interfaces are different facts; one coarse bucket
would let a newly appearing miss be swallowed by existing noise, exactly the moment it must be
seen.

Why process-level first occurrence: the same IID is queried dozens of times in one enumeration
(once per object), and repeated lines carry no new fact. One first line answers "what does the host
want to use"; repeats go to the trace level. Probing an optional interface and missing is normal
(many IIDs are tried one by one), which makes it tracing information.

## `ClassDeclaration`

The declaration of one VST3 class: `getClassInfo` / `getClassInfo2` / `getClassInfoUnicode` share
one set of facts.

Why they must share: the ARA contract requires `PClassInfo.name` of the processor class to equal
`ARAFactory.plugInName`, and the host pairs the ARA main factory with the audio processor by it
(see the `IMainFactory` notes in `ARAVST3.h`). When each of the three entries writes its own
literal, any drift keeps the host from pairing them, and the symptom "the plugin loads but never
enters ARA" is extremely hard to locate.

## `class_declaration`

Class index to declaration; out of range returns `None` (the host should only ask 0..=2). Index 0 =
audio processor component, 1 = ARA main factory, 2 = editor controller (consistent with the notes
of `factory_count_classes`).

Why the sub-categories are no longer `Fx|OnlyARA`: the semantics of `kOnlyARA` is "works only with
ARA and not as a normal insert plugin" (`ivstaudioprocessor.h`). That was true at the time: on a
non-ARA insert there was no document and no authorized PCM, so `audio_process` could only output
silence. It is no longer true: the plugin now has the Capture path. On a non-ARA instance the audio
is captured from the VST3 input bus in real time (or offline), aligned onto the plugin's own
timeline by `projectTimeSamples` of `ProcessContext`, then processed and output as usual. So "as a
normal insert plugin" really works, and still declaring `OnlyARA` would be a lie that misleads the
host: most hosts then do not list the plugin among normal FX, and users cannot even try it.

Why `kNoOfflineProcess` must never be added in passing: bounce / export is the second (and best
quality) Capture path; the host runs the whole range with `kOffline` faster than real time.
Declaring "I do not take part in offline processing" would cut off one arm.

Relationship with the ARA pairing: the ARA contract requires the processor class name to equal
`ARAFactory.plugInName` (see `ClassDeclaration`); sub-categories do not take part in that pairing,
so changing them does not break the ARA entry.

The category string of the main factory is given by the adapter (same source as the constant in the
shim); when unavailable it falls back to the canonical literal.

## `PluginFactoryVtbl`

`IPluginFactory3` superset vtable (advertises only `FUnknown` / `IPluginFactory` /
`IPluginFactory2`). `IPluginFactory` inherits directly from `FUnknown` (not from `IPluginBase`), so
`getFactoryInfo` follows `release` immediately, with no `initialize` / `terminate` in between.

## `factory_query_interface`

Accepted interface to name: both hits and misses are logged: the list of misses is first-hand
evidence of "what the host wants to use", and hits answer "which version of the factory interface
did the host take".

## `factory_get_class_info2` and `factory_get_class_info`

`kUnicode = 1 << 4`. The common static metadata of the classes. `PClassInfo` is the slim version:
only cid / cardinality / category / name. The phase-two edit session lives in the host process and
does not claim a cross-process processor/controller split.

## `factory_get_class_info_unicode`

`IPluginFactory3::getClassInfoUnicode`.

Why it must really be implemented: Steinberg's own hosts actively query `IPluginFactory3` (measured:
`factory queryInterface miss iid=ABA25545...` in the Cubase log). This entry used to answer
`K_NOT_IMPLEMENTED`, and `factory_query_interface` did not accept the interface either, which for
the host means "this factory has none of the interface versions you know". UTF-16 names are the
only reason this interface exists, so the content comes from the same source as
`factory_get_class_info2` (see `class_declaration`) and no second literal is written.

## `factory_create_instance`

Host not asking for any interface we implement: destroy the object just created per the VST3
convention (the refcount is still 1 and the pointer was not handed to the host). When
`queryInterface` handed out a host reference, the factory must consume its own initial reference;
the host's owning reference keeps the object, and this only drops the factory's.

VST3 contract: `createInstance` hands out only the interface the host really requested; when the
requested IID is unsupported it must destroy the object and answer `kNoInterface`. This used to hand
out the main interface unconditionally: a host asking for another interface then calls methods with
the wrong vtable, and the fault lands in the host's code (measured: Cubase 15 crashing with a null
write inside `araservice.dll`, with our module neither on the stack nor in the crashed process's
module table, the typical shape of "the host used an interface that does not belong to it").

The adapter supports two interfaces: `ARA::IMainFactory` (itself) and `FUnknown` (base class, same
object base address). Both simply hand out the main interface. On the rejection path, the `adapter`
is dropped there: its only COM reference is consumed and the host gets no object.

Why the ARA main factory creation is logged: creating it is the first signal that the host
explicitly wants to take the ARA path (measured with Cubase: created twice before loading). Putting
it on the same timeline as "was a document controller really bound later" shows at a glance where
the host stopped. After success the adapter is leaked to the host, which manages the refcount until
the final release.

For the controller path: `queryInterface` has handed out a host reference and the factory must
consume its own initial reference. That step used to be missing: each delivered controller instance
permanently leaked one `ConnectionState` (with an `Arc` and two Mutexes), growing slowly when the
host repeatedly inserted and removed FX.

## `ProcessContextRequirementsVtbl`

The vtable of `Vst::IProcessContextRequirements`.

Why an independent sub-object and not a 12th slot appended to `AudioProcessorVtbl`: the SDK
declares `class IProcessContextRequirements : public FUnknown`; it does not inherit
`IAudioProcessor` (compare `IComponentHandler2 : public FUnknown` and
`IComponentHandler3 : public FUnknown`, the consistent VST3 way of writing "extension interfaces").
So its vtable has only 4 slots: 3 of `FUnknown` plus `getProcessContextRequirements`. If it were
wrongly appended as slot 12 of "inherits IAudioProcessor", the host would call
`getProcessContextRequirements` on slot 3, which holds `setBusArrangements`, and the host would use
a return value as a bit mask. In a host this looks like random graph-optimization anomalies,
extremely hard to attribute.

The returned pointer follows the existing technique of `connection_vtbl`: it points at the vtable
field embedded in the object, and `base_from_context_requirements` maps it back to `Processor`.

## `Processor`

The processor object. The first three fields (component vtable pointer, shared reference count,
processor sub-object vtable pointer) are a layout contract: `IComponent*` points at the object start
and `IAudioProcessor*` points at the address of the `audio_vtbl` field. The other fields are used by
Rust only.

### `Processor::context_requirements_vtbl`

The `IProcessContextRequirements` sub-object (see that vtable). Why one per instance and not a
shared static: sub-object identity must correspond one to one with its owner. The host may query
each instance of one module once, and the pointer returned by `queryInterface` must map back to the
correct `Processor`; a shared static object would give two instances the same address.

### `Processor::create`

Builds the processor: one companion processor binding plus ARA entry adapter per instance, so
several instances do not compete for one binding.

Audio thread zero allocation: the two switches are initialized from environment variables (which
allocate a `String`). They are warmed up at component creation (host UI thread), so the first audio
callback does not allocate. The host identity must be resolved once in `create`: `initialize` may
not be called and `getName` may return unknown, and the preview decision must not hang on a
diagnostic field written only in `initialize`.

Why `factory`/`roles` are handed to `HostEntry`: the companion's "already bound" is
processor-level. When the host reopens a project it reuses the same `Processor`, while the one-time
flag is still true after the previous document closed; `HostEntry` must rebuild an equivalent
binding at the same place, so it needs the original construction arguments and not just a
once-created object.

## `component_query_interface`

`IProcessContextRequirements` (mandatory since VST 3.7): the host queries it once at Setup Done and
caches it, so it must return before the generic miss log, otherwise the log would record it as
"the host queried an interface we do not know".

ARA entry points are forwarded to the companion adapter, which does IID matching and reference
counting. Key: judge by the IID the host actually requested first; forwarding unconditionally is
wrong. The companion's `query_interface(kind)` asks "do you support this ARA interface" for the
given kind and always succeeds. If the host asks for another interface (measured: it asks for
`IEditController`), returning an ARA pointer unconditionally makes the host call methods with the
wrong vtable and crash.

Host compatibility gate: the VST3 bridge of the VEGAS family (measured with ACID Pro 11) records a
module that hits an ARA entry point during scanning as an ARA plugin, then rejects loading it in
the add path because its own infrastructure is missing (error code 0x8004E204, the module is not
loaded at all). The entry points are hidden for that family so the plugin loads in normal insert
form. Evidence chain and switch: `hifishifter_plugin::host_identity::hide_ara_entry_points`;
`HIFISHIFTER_NO_ARA=1` is still a global probe regardless of host. An ARA IID that matches but is
hidden by the gate gets its own log line that explains "why miss", instead of falling into the
generic queryInterface miss.

## `component_initialize`

QI/GetApi can re-entrantly release the host component reference; the short reference only keeps the
plugin storage of this call alive, not the project/take. QI may re-enter `close` first and then
return a new reference; when initialization is refused, that reference must not stay in a closed
connection.

Reaching the point after QI/bind means the component was not re-entrantly closed during them; only
then is the host application name read once (diagnostics only, see
`connection::host_application_name`).

## `component_get_controller_class_id`

The probe provides a minimal edit controller: REAPER needs it to finish an ARA insertion.

## `component_get_bus_info`

Reports the negotiated result faithfully: `setBusArrangements` accepts any speaker arrangement the
host gives (the value is a bit mask: kMono=1, kStereo=3, 5.1=63, ...) and the channel count is the
number of set bits. The old mapping `1 => 1, _ => 2` knew only mono/stereo: when the host
negotiated 5.1, `getBusArrangement` answered 6 while this reported 2, so the comment and the two
implementations contradicted each other. The render side is generalized to any channel count
(`copy_block` handles only the first two channels, `audio_abi::clear_outputs` clears the rest by
`num_channels`), so this simply reports the truth. When nothing was negotiated, `bus_arrangement`
defaults to kStereo(3) => 2.

Why a shared constant for the bus name: the host's routing UI displays bus names directly to users;
the CLAP port name is the same thing in another ABI. Before, a literal single character 'M' was
hardcoded here and the CLAP side used an empty string, so one plugin showed two names in the two
shells.

## `component_set_active`

Why the host adapter is rebuilt on `setActive`: the thread where the component is initialized and
the thread where the host really runs model/UI callbacks can differ (project loading thread vs UI
thread), and all `NativeHost` queries must return to the thread they are bound to. When the old
adapter's thread does not match, `refresh_ui_inventory` / `refresh_host_geometry` silently fail,
showing as "waiting for host audio". The adapter is rebuilt once on the current thread from the
`IHostApplication` reference the component holds; a failure only degrades to ARA-only and is no
worse than before.

Why the line is logged: `setActive` is the closing point of the ARA binding window: the contract
says `bindToDocumentControllerWithRoles` may only be called before it (`IPlugInEntryPoint2` in
`ARAVST3.h`). `ara_bound` false is direct evidence that "the host treats the plugin as a normal
insert effect"; Cubase measured exactly so, and before this no log line said it directly, it had to
be inferred by comparing two sessions. The activation sequence (resume suspended preview / clear the
previous pass geometry / active resync) comes from the shared lifecycle entry: CLAP `activate` calls
the same method.

Why the logs are flushed here: `setActive(0)` is the moment the host says "done for now", and often
the last stop before suspension (editor closed, project unloaded). The 2-second age gate of the log
cannot catch "frozen right after"; flushing actively at the unload point costs one write.

## `component_set_state`

Why OK is returned even on a restore failure: when `setState` returns failure, the host may abort
the restore of that instance, or mark the plugin "state corrupt" when reopening the project. An
unreadable old save should only drop that edit, not make the whole project fail to load. But the
"drop" must be visible: the true reason is recorded into the restore state, the UI reports
`restore_unresolved` and the diagnostics bundle carries the reason.

## `component_get_state`

Why OK even when encoding fails: the contract of `encode_state` is "always yield a usable payload";
even if it fails unexpectedly, a valid empty state is written instead of letting the host treat the
save as failed. The marker is set only after a complete payload was really written: on failure the
payload is empty, and the controller should still get a complete one (it encodes again itself).

## `audio_set_bus_arrangements`

Why 0 also counts as unsupported: when the host proposes "drop this bus", the right answer is
`kResultFalse` ("I cannot add or remove buses dynamically"), so the host keeps the 1-in 1-out we
declared. Pretending to accept would make `getBusCount` and `getBusInfo` contradict each other, a lie
to the host.

Why any arrangement is accepted: only `kMono`(1) and `kStereo`(3) used to be accepted, while most
hosts **kick the plugin out of the slot** when `setBusArrangements` returns `kResultFalse` (the user
sees "the plugin disappeared" without any notice). 5.1 / 7.1 / any surround track was therefore
unusable. The current trade-off: accept the arrangement the host gives, process only the first two
channels internally and keep the rest silent; better partial work than vanishing from the slot (see
`PlaybackSnapshot::copy_block` for the render side and `audio_abi::clear_outputs` for the clearing
point). The negotiated result is recorded: `getBusArrangement` must answer it faithfully, otherwise
the host organizes buffers with the wrong channel count.

## `audio_get_bus_arrangement`

Answers the negotiated result (kStereo by default when nothing was negotiated) instead of
hardcoding kStereo unconditionally.

## `audio_setup_processing`

The host provides the SDK setup structure readable for the duration of the call. `setupProcessing`
is a determinate moment on the host UI thread; identity is resolved once more here so wrapper /
ancestor-chain evidence is in place before the first `process` (idempotent).

Why the process mode is no longer written here: it is settled in one place by
`owner.setup_processing` (CLAP `activate` calls the same method). Two write points inevitably
drift: VST3 once wrote 1 (kPrefetch) while CLAP did not write at all. The diagnostic recorded is
the host-declared per-block maximum (not an allocation limit; the current implementation does not
allocate from it).

Why the sample rate is no longer rejected: only 44.1/48k used to be accepted and every other rate
got `kResultFalse`, while most hosts **kick the plugin out of the chain** on `kResultFalse`: in a
96k/192k project the user sees "the plugin disappeared" without any notice. The internal render
still produces snapshots at 44.1/48k and other rates are linearly resampled by
`PlaybackSnapshot::copy_block` (degraded, audible, logged). A real multi-rate render pipeline is a
separate piece of work; first make sure the plugin stays present.

Why OK and not `kResultFalse` for an unsupported sample size: `kResultFalse` makes most hosts kick
the plugin out of the chain. We cannot read f64 planes but can silence them in `process` by the real
width (`silence_unsupported_sample_size`); silent-but-present is a diagnosable degradation, better
than silent disappearance. The early `return` here was removed: it used to skip both
`set_setup_sample_rate` (the authoritative rate `process` uses to select a snapshot) and
`arm_capture_rendering` (loading the host clock and the synthesis queue), so "the host uses 64-bit
samples" showed in the log as "the plugin does nothing": no clock, no capture and no record
pointing at the cause. Now setup runs to the end and only "the output will be silence" is stated
clearly. The line is logged at WARN because it used to be hidden at INFO, and field logs had **0**
`[vst3]` lines, so a user report gave us no information about what the host declared.

Accepted domain aligned with `render::source` (8k..=384k): the lower bound used to be 44.1k on the
grounds that the internal snapshot never downsamples. But returning `kResultFalse` for host rates
below 44.1k also makes most hosts kick the plugin out of the chain (the same class of failure as
`symbolic_sample_size`). The source read domain already accepts 8k (`render/source.rs`), so this is
aligned with it; after accepting, output uses the linear resampling of
`PlaybackSnapshot::copy_block`. Below 44.1k it is downsampling, and linear interpolation has no
anti-alias filter, so there are clear images; a separate warning is therefore logged (a diagnosable
degradation is better than silent disappearance). Rendering the internal snapshot at the host rate
(removing this downsampling) is a separate piece of work.

The authoritative sample rate is recorded: `process` uses it (and not `ProcessContext::sample_rate`)
to select the snapshot, which guarantees that a rate accepted by setup is never rejected later on
the audio thread (see `ExtensionOwner::setup_sample_rate`).

Why sample rate and offline preparation are settled together here: `setupProcessing` is the only
moment the SDK guarantees to be before any `process` and on the host UI thread. The host clock, the
synthesis queue and `prepare_owner` must be in place before the first block, and an offline render
must have its result ready before it outputs the first block (otherwise the product is silence, a
data-correctness failure). CLAP has no separate setup callback; its `activate` calls the same method
(see `ExtensionOwner::setup_processing`).

Why a failure still returns `kResultOk`: `kResultFalse` makes most hosts kick the plugin out of the
chain entirely (the user sees "plugin disappeared" without any notice). Keeping the plugin makes the
offline product silent but leaves a clear reason in the log; a diagnosable degradation is better than
a silent disappearance.

## `audio_set_processing`

The SDK allows calling this from the audio thread; synchronous file logging is forbidden. The whole
start/stop sequence comes from the shared lifecycle entry (CLAP `start_processing` /
`stop_processing` call the same pair of methods).

## `audio_process`

Host audio callback: the complete render scheduling and PCM snapshot output are done in
`audio_process_inner`; this layer is responsible for panic containment and slow-block metering.

Why the guard must be inside the extern function body: this callback is called by the **host audio
thread**; a panic crossing the `extern "system"` boundary is UB and takes the whole DAW session with
it (the uniform discipline of `thread-model.md`, enforced per entry by `check-ffi-guards.py`). After
a catch it outputs silence (no leftover of the last block) and only does atomic counting: the audio
thread must not write files or wait on locks.

Why counters and slow blocks live in the shared layer: `crate::audio_stats` is one reading shared
by both formats; CLAP's `process` records the same atomics. They used to live in this file, so the
diagnostics bundle of a CLAP session always reported 0.

Why only atomics and no log: the audio thread cannot write files or contend for the limiter table /
log lock (`realtime_callbacks_do_not_enter_the_file_logger`), while slow blocks appear exactly at
the worst moment. Count + peak go into atomics and the diagnostics bundle (`audioSlowBlockCount` /
`audioSlowBlockPeakMs`) writes them out; existing tests guarantee zero logs and zero allocations for
healthy small blocks. On a rejected `ProcessData` shape the function can only return OK and must not
panic twice.

## `audio_process_inner`

Why Capture observation and capture come before the shape check: see
`ExtensionOwner::capture_observe`. Recording depends only on the position the host gives and the
input the host gives, not on the shape of the output bus. It used to sit after the
`num_outputs == 0` early return, so the unrelated fact "the host did not connect our output" made
the plugin record nothing and kept `sawContext` from ever being set (the record button in the UI
stayed gray). Only `InvalidArgument` (invalid `data` itself) is skipped: in that case not even the
fields should be read.

T23: `process` is one of the few entries the host **always** reaches periodically, so it is the
most reliable exit on the plugin side for the dead path "the host no longer calls back"; sample
precision is accounted here too. Both are in `begin_process_block` (CLAP's `process` calls the same
method) and they must happen before any shape check: when the output bus shape is invalid, recording
and "why silent" still have to be accounted.

Why 32-bit float must be required: when the format is not 32-bit, the `channelBuffers32` union
member is really `channelBuffers64`, and reading it as `f32` reads garbage.

Why the state bits are converted into a neutral description here: the VST3 state bits are decoded in
this one place; after that only facts are looked at. The observation order (offline pass -> capture
-> host samples) and its dependencies are written in `observe_input_block` (CLAP goes through the
same method), and the shell does not restate them.

Why translate into a neutral block before arbitration: every criterion of the output path (gating,
no clearing in-place, no pre-clear before layered copy, offline failure, pass-through of unknown
shapes) depends only on "how long is this block, which planes did the host give, whether to pass
through", not on whether the host is VST3 or CLAP. Translated once, both formats run the same code
(see `render::extension::render_block`). An unsupported sample width (kSample64) is silenced by its
real width and the plugin stays in the chain; other shape problems (multiple buses and so on) are
still reported as failure; see `silence_unsupported_sample_size`.

## `EditControllerVtbl`

The `IEditController` vtable (13 controller methods after `IPluginBase`). Controller parameters are
not used yet; `createView` returns a real native view. REAPER needs `getControllerClassId` to point
at a real class, otherwise it judges the insertion failed and unloads the module.

## `EditController::pending_state`

Staging when the controller gets the state before the route. Why needed: the host may use only the
`IEditController` channel, and `setComponentState` / `setState` often happen before `createView`
and before the view is connected, when `editor_link` has no owner yet. It is stored first and
re-delivered at `setComponentHandler` / `createView`.

A controller may hold an owner before the view (the host may use only the `IEditController`
channel), so it also enters the heartbeat table; otherwise nobody advances the host-side periodic
work during that time.

## `EditController::flush_pending_state`

Hands the staged state to the owner; when the owner is not available it is put back unchanged. Why
it is recorded in the restore reading: the same discipline as `IComponent::setState`; failure must
be visible in the UI and the diagnostics bundle (`restore_unresolved`), otherwise the user only sees
"parameters are gone" and not one error line is in the log.

## `EditController::state_bytes`

State payload of the controller channel: when the owner is available it mirrors the component
state, otherwise the staged or empty state.

When the component has already written, only a marker is returned. VST3 requires the component and
the controller to each implement `getState`, and the host puts both byte sequences into the project
file. When both are byte for byte identical, half the project size is the same document: field
forensics found two 251 KB JSON blocks in a `<VST>` block with the same SHA-1. When the component
has already written, the controller only needs to return [`CONTROLLER_STATE_MARKER`], and reading it
back, once recognized, is a no-op.

Why this is safe: the marker asserts "the component's copy is already there", and the host always
calls `getState` with the component first (the VST3 save order). If the host saves only the
controller (without calling the component `getState`), the marker is not set and the controller
writes the full payload as before.

## `EditController::restore_bytes`

Restore on the controller channel: apply directly when the owner is available, otherwise stage. The
component's copy has already been restored (see `state_bytes`): the marker is its placeholder, not
data. The marker means "the component's copy is already there"; it is not set again here: reading the
marker shows that the component payload really exists in the loaded project, and the component's own
`setState` sets the marker.

Why the same reading as the component channel: the two channels (`IComponent::setState` and
`IEditController::setState`) read the same payload and fail on the same thing; recording the reading
on only one of them would leave half the users unable to see "parameters were not read back".

## `edit_controller_set_state`

Why `E_NOTIMPL` is no longer returned: a few hosts use only the controller channel, and answering
not-implemented keeps them from saving/restoring any edit. This shares the restore logic with
`IComponent::setState`.

## `edit_controller_set_component_handler`

After the host connects the controller the route is usually established; early controller state is
re-delivered then.

## `edit_controller_create_view`

Why WARN: it is the only evidence that "the host really wants to open a window"; without it, the
user log cannot tell whether a blank panel is "no window opened" or "opening the window failed".
Temporary probe: `HIFISHIFTER_NO_VIEW=1` produces no `IPlugView` at all, used to decide whether
"host freeze" comes from our view implementation. After the view is created the route may already
be available: the early controller state is re-delivered once (put back when unavailable).

## Process context requirements

Which `ProcessContext` fields we ask the host to provide.

Why the mask must be exact and not "everything": the mask is asked once at Setup Done and cannot be
changed afterwards (SDK text "It cannot be changed afterwards."). Both directions have a cost:

- Asking too little: the valid bit of that field is never set. The cost is detectable (we already
  read the valid bits and fall back to the last valid reading) and affects only the one feature that
  needs it.
- Asking too much: the host does extra work, unused, for every audio block (chord detection and MIDI
  clock resolution are computed per block). The cost is undetectable: no log, no error, only "this
  plugin made the project slow".

So only fields that are really consumed are requested, with the consumption point noted per bit. When
a new need comes, change this one place; the cost is only that old instances in this session do not
get it, not that it is never obtained.

Bits: `kSystemTimeValid` for the diagnostic reading of `TransportClock` (`observe` in
`render/transport.rs`); `kContTimeValid` for diagnostics and as side evidence of "is this block a
loop wrap"; `kProjectTimeMusicValid` for bar/beat display and for bar alignment of Capture ranges;
`kCycleValid` because Capture's "record only the loop range" needs the loop start and end;
`kTempoValid` is the only source of `TransportClock::tempo()`; `kTimeSigValid` is the only source of
`TransportClock::time_signature()`; the transport state bit covers `kPlaying` / `kCycleActive` /
`kRecording`, and without this bit `kPlaying` is undefined, while `audio_process_inner` and Capture
recording both rely on it to tell "stopped" from "playing".

Deleted `NEED_BAR_POSITION_MUSIC`: its comment said "grid snapping needs bar lines", but nothing in
the whole repository reads it: snapping uses `projectTimeMusic` and `tempo` (see `snap` and
`TimeRuler`). The team discipline is "do not ask for what is not consumed": an extra bit makes the
host compute one more thing for every audio block, undetectably.

## `process_context_requirements`

The return value of `IProcessContextRequirements::getProcessContextRequirements`.

Why a union and not either one by current mode: the value is asked once at Setup Done, when we do
not yet know whether the host will bind ARA (ARA binding may happen before this call, see
`ARAVST3.h:165`, but the host may also never bind). The two paths need different things: the ARA
path needs tempo / time signature, the Capture path needs transport state / loop. Choosing one
leaves half the scenarios without data, so the union is returned.

## `pcr_get_process_context_requirements`

Why `this` is ignored: the requirement set is a module-level constant and does not change per
instance. `this` still takes part in `addRef`/`release` (the count must land on the owner), but there
is no need to map back to the object here. Returning 0 means "ask for nothing", a safe degradation:
the host sends less information and we fall back to defaults by the valid bits.

## `new_main_factory_adapter`

Builds the ARA main factory adapter (`ARA::IMainFactory`).
