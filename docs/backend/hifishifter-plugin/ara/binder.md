# binder.rs

Source: `backend/hifishifter-plugin/src/ara/binder.rs`

Format-independent ARA instance binding: VST3 and CLAP share one copy of the decision logic.
VST3 enters through the `ARAVST3.h` plug-in entry point and CLAP through `bindToDocumentController`
of `ARACLAP.h`. Their ABI shells differ, but the judgements at bind time are identical: are the
role bits valid, is the controller a still-live document of this product, was the generation
negotiated, must the companion's one-shot binding be reset, must a repeated bind of the same
document be reused idempotently, and which trace to leave on failure.

These judgements used to live only in `ara_entry.rs`. The CLAP side would either have copied
them (two copies inevitably drift) or bypassed them (diverging behaviour). Now there is one copy:
each shell converts the format callback into one call to `AraBinder::bind` and implements
nothing else.

## `CompanionSlot`

A resettable container for the processor-level companion binding.

Why a container: `CompanionProcessorBinding::bind` is one-shot. The companion only writes
`lifecycle.bound = true`, and the `Drop` of `CompanionControllerBinding` does not reset it. The
processor instance survives across projects: when the host reopens a project it reuses the same
instance slot, so the second `bind` always returns
`Err("companion processor is already bound")`. Mistaking that for "host bound twice" and
returning a null extension instance means the plug-in never binds again: neither existing ARA
data nor newly imported audio loads, and only removing and re-adding the plug-in helps (which
creates a brand-new processor).

Why the binding is created lazily: the companion's `bind` requires "current thread == thread that
created the binding". A processor may be created on the project-load thread and bound on the
UI/model thread; creating the binding at instance creation would pin `model_thread` to the wrong
thread. Creating it at the first `bind` captures the model thread the host actually uses, and
after every reset it is rebuilt on the new bind thread.

### `CompanionSlot::reset`

Factory and roles must stay unchanged: they decide the association and the role set the host
sees. Reopening a project is not "changing product shape", only "changing document".

## `AraBinder`

Why it carries no format: both shells hold it and write their own callback signatures (the VST3
COM shim, CLAP's `ClapAraPluginExtension`), but which document to bind to, whether to hand out an
instance, and what to record afterwards exist only once, here.

## `AraBinder::new`

`class_name` is the name the host uses to pair the main factory with the audio processor: for
VST3 the processor class `PClassInfo.name`, for CLAP the descriptor plug-in ID. A name mismatch
means the association the host holds is not this product's; it must be rejected on the spot
instead of binding a document of unclear origin.

## `AraBinder::bind`

Every failure returns null and leaves a trace: a silent null hands "the host crashes in its own
code" to the next person to investigate.

Why the live keys are logged when the controller is unknown: "controller not in the table" can be
a failed create, lost initialize state, or the host passing a different ref. Without the line the
field shows only a null extension instance and cannot tell the three apart, which need entirely
different handling.

Why `info`: this is a normal lifecycle reading (one line per bind), not an anomaly. It is invisible
at the default verbosity and the user raises it to "medium" when needed; "the default level keeps
only real faults" is exactly why the four verbosity levels exist.

Why a retry loop: the companion's `bound` flag is one-shot while the processor instance survives
across projects. When a project is reopened the host reuses the same instance slot, hence the
same processor, and the second bind is necessarily rejected with "already bound". The correct
action is to replace the whole companion binding object and try once more, not to hand the host a
null.

Why at most two attempts: one normal attempt plus one retry after a reset. If it still fails after
a reset, "stale binding" is not the cause, and looping further would only tear down and rebuild
repeatedly, making the scene harder to diagnose.

Why reset is safe at that point: the old `CompanionControllerBinding` is still held by the owner's
`binding` / retired list, and it owns an `Arc<BindingState>` itself; dropping the processor-side
object does not leave it dangling.

Why the interface list is logged: the ARA contract requires an interface for every role the host
assigned (original wording in the `ARAPlugInExtensionInstance` documentation). A missing interface
reaches the host as NULL, and it crashes in its own code at the moment it is used. Measured with
Cubase 15: the view role lacked its interface, and the crash was a null read inside
`araservice.dll` when the editor opened, with nothing pointing at the plug-in. This line turns
"what exactly did we hand the host" into a readable fact.

## `role_names`

Why print names: `assigned=0x6` makes the reader convert a bit mask. A user reporting a fault
neither will nor should do that, while "PLAYBACK_RENDERER is missing" is the most direct clue for
"no audio" and must be visible at a glance.
