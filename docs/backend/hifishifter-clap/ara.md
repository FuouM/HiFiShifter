# ara.rs

Source: `backend/hifishifter-clap/src/ara.rs`

The ARA hookup of CLAP: an entry-level factory table plus an instance-level extension.

## Single implementation

This module only does the **ABI adaptation** for CLAP: it turns the two ARACLAP.h callbacks into
calls on `hifishifter_plugin::ara::binder::AraBinder`. Role validation, document lookup, the
generation negotiation check, companion reset and idempotent reuse all live in that shared
implementation. The VST3 shell calls the same methods, so the two formats cannot diverge on
decisions such as "which document to bind to" or "whether to hand out the interface".

## Why the companion's CLAP adapter is not used directly

Its `extension_builder` argument carries only two role bits and **does not hand over the controller
reference**, while binding must find this product's document session by controller identity (one
process can hold several documents at once). Without that argument the only option is "guess the
most recent document", which hands correctness to timing. This module instead uses the companion's
**same** `ClapAraPluginExtension` struct and `ClapAraEntry` factory table, and only connects the
callbacks to the shared binder.

## Only ARACLAP.h IDs are answered, never REAPER's private draft ID

Since 6.71 REAPER queries instances for `com.celemony.ara.plugin_extension.draft/1` (a 2022 private
draft that never entered any version of ARACLAP.h). Answering it does let REAPER build the complete
ARA handshake (document controller, tempo map, region sequences, authorised PCM), but as soon as
the timeline **contains an audio item**, REAPER 7.85 crashes in its own code with an access
violation:

- The crash site is `reaper.exe+0x5a677`, instruction `mov rcx,[rbx+8]`, where `rbx` comes from
  `[rbp+8]` and is `NULL`: REAPER registers an "empty renderer" as a valid object in a pointer
  array, and its `test rbx,rbx; je` jumps right into this dereference instruction, so the null
  check is effectively absent at machine-code level.
- The null object is the **playback renderer**. ARACLAP.h specifies that
  `bind_to_document_controller` may be called only once per `clap_plugin` instance and carries
  only one set of roles, so several roles need several instances. Measured: REAPER calls
  `create_plugin` only **once** (a single log line), never creates the playback instance
  afterwards, and never asks the entry-level `get_factory` for an ARA factory (its binary contains
  only the one ARA-CLAP string above).
- It does not depend on the interface the plugin returns: forcing this instance to take
  `playback|editor|view` at once (the log confirms all three interface pointers handed over were
  non-null), filling the ARA 1 legacy fields, and disabling the synchronous PCM read of
  `samples_access` all crash the same way.
- On the same machine with the same audio, the **VST3 form does not crash**: REAPER creates two
  instances for VST3 and gives `playback` to the second one.

Conclusion: this ID is not a usable host contract. Answering it brings the host's null-pointer
defect to the user, and no plugin-side code can make the host create the missing instance. This
module therefore recognises only the factory/instance IDs finalised in ARACLAP.h. The CLAP plugin
in REAPER runs stably in Capture form; when ARA is needed use the VST3 form (through the official
`ARAVST3.h`, measured stable). The list above is the complete evidence.

## `CLAP_EXT_ARA_PLUGIN_EXTENSION_REAPER_LEGACY`

The instance-level extension ID of the 2022 private draft used by REAPER 7.85 (and from 6.71 on).

Why only the constant exists and it is never answered: answering it makes REAPER crash in its own
`reaper.exe+0x5a677` when the timeline holds an audio item. The constant stays so that the test
`the_reaper_legacy_id_is_never_answered` pins "this word must never appear in the answer branch"
as an executable fact: anyone who wants to "be compatible while at it" is stopped by the case
first.

## `note_ara_handshake`

Registers one ARA handshake.

Why there is only the one reading in the shared layer: "did the host treat this plugin as an ARA
plugin" is a **format-independent** fact. It is set by the entry-level factory query and the
instance-level extension query together and ends up in the diagnostics bundle and in the page
bootstrap's `araDiscovery`. A separate `ARA_HANDSHAKE_STARTED` atomic used to exist here, so one
fact had two states, and one missing set produced the contradiction "the diagnostics bundle says it
was asked, the page says it was not".

## `ara_entry`

Why a failure is cached as well: `OnceLock` runs once. A host may query the extension repeatedly;
rebuilding the factory each time makes no sense and floods the log, and the failure reason is
already in the log.

## `get_extension`

Instance-level ARA extension query.

Only the two ARACLAP.h IDs are recognised: the stable and the draft/2 compatible ID point to the
same `clap_ara_plugin_extension_t` and return the same `PLUGIN_EXT` and the same binder. REAPER's
private draft ID is **explicitly excluded**: its host implementation has a null-pointer defect on
the playback path and answering it crashes the host on real machines (see the module notes above).
This is not a "capability downgrade" but "not importing the host's defect": the same ARA capability
is still fully provided by the VST3 form.

Why the ARA query itself is logged: in the field "the host never asked" and "it asked but was
refused" both look like "no clips in the plugin", but the remedies are opposite: the former is an
ARA the host does not support, the latter is a capability boundary. One log line separates the two,
and the criterion only looks at the ID prefix; it never branches on the host name.

## `attach`

Connects this instance's ARA binder at `plugin->init`.

Why in init: the CLAP ARA contract requires the host to finish `bindToDocumentController` before
`activate`, and `init` is the only instance callback that is certainly earlier. Only the binder is
built here, not the companion binding object: that one must be built lazily on the thread that
really binds (see `CompanionSlot`).

## Temporary probe

`HIFISHIFTER_NO_ARA=1` exposes no ARA interface, with the same name and meaning as VST3's
`queryInterface` probe. It is used to decide whether "opening the FX window freezes" comes from the
ARA side.

## Tests

### The REAPER private draft ID is never answered

The core invariant of this fix: answering the ID makes REAPER 7.85 crash at `reaper.exe+0x5a677`
(a host-side null pointer; three plugin-side changes were measured to crash the same). The case
pins it as an executable fact so that nobody brings the crash back by "being compatible while at
it".

Even when the instance has no ARA binding, the ID must not be put into the answer branch just
because "null is returned anyway": the null of an empty instance and "this ID is not on the
whitelist" must be the same result, but the reason must be unique.
