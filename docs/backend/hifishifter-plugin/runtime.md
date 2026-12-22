# runtime.rs

Source: `backend/hifishifter-plugin/src/runtime.rs`

The process-wide ARA runtime: one ARA factory plus the companion association that VST3 and
CLAP use to pair the ARA main factory with the audio processor. The ARA factory has to stay
valid for the whole process lifetime (the host keeps querying it), while a VST3 module may be
`initialize`d and `terminate`d several times. Leaking the factory until process exit is the
simplest approach that matches the ARA contract; the earlier probe used the same shape. The
product model differs from the probe only in that it accumulates an `AraDocument` instead of
counting, and logs through `log`.

## `StaticFactory::factory_raw`

- Why it exists: the ARA contract requires the processor class `PClassInfo.name` to equal
  `ARAFactory.plugInName`; the host uses that to pair the ARA main factory with the audio
  processor (see `IMainFactory` in `ARAVST3.h`). `vst3::factory_declaration_tests` reads
  `plugInName` back to pin this invariant. The symptom of drift is "the plug-in loads but
  never enters ARA", which nothing would catch without the assertion.
- Why read-only: the factory is held by a `OnceLock` and leaked until process exit. Only the
  read-only pointer needed to check metadata is exposed; no accessor that can mutate state
  should exist.
- Why `cfg(any(test, feature = "test-support"))`: the only caller is test code. Without the
  attribute the method is "never used" in product builds and
  `clippy --all-targets -D warnings` fails. Same treatment as the other read-only accessors
  of this kind.

## `factory_capabilities`

The capability set advertises only what the plug-in really honours.

Why there is no `CONTENT_FADES`: the ARA contract (`ARAInterface.h:993-996`) says that
advertising this bit means the host hands the boundary fades of a region over to the
plug-in. We do not render host-delegated fades. The two fade bits are only recorded and
displayed; the only audio-side consumer is a rejection path (`render/snapshot.rs` reports
`UnsupportedTransform` when `allow_fades == false`), and the head/tail snapshots are always
`(0,0)`. Advertising it would promise something we cannot do: the host would stop applying
its own fades and the boundaries would click.

Why we cannot simply implement it: ARA provides only two booleans ("head/tail has a
content-based fade"), not the fade length or shape (`LOST_FIELDS::FadeLength` and
`FadeShapeAndCurvature` are genuinely unavailable). Without them the plug-in would have to
guess a fade curve, which is worse than letting the host use its own correct curve.

Why no analyzeable content types: `analyzeableContentTypes` stays empty. A one-off host
probe once tested the hypothesis "Cubase withholds events because the plug-in cannot
advertise the musical duration of the material". The logs refuted it: during the whole
session the host never called `getAudioSourceContentGrade`,
`isAudioSourceContentAvailable` or `createAudioSourceContentReader`, and never started an
analysis request. It never asked about content at all. The real cause was
`createAudioModification` treating the null hostRef passed by the host as a hard error. The
probe was removed rather than keeping the answer to a question that is already closed.

## `lowest_supported_generation`

Returns the lowest ARA generation this platform can declare.

Why 2.0 Draft cannot be hard-coded: on aarch64 the ARA headers do not expose enum values
older than 2.0 Final. `ApiGeneration::supported_on_target` in `ara2_bridge` checks exactly
that, and `Factory::build()` answers `Unsupported` when the lower bound is unsupported. The
consequence is not "one generation fewer" but that the whole runtime cannot be built:
`runtime()` returns `None`, `Processor::create()` returns `None`, and the factory answers
`kNoInterface` to every `createInstance`. The plug-in could not create a single instance on
aarch64. The linux-aarch64 handshake probe reported exactly this (`createInstance failed:
-2147467262`), and macOS arm64 behaves the same; there step 8 of the verification is skipped,
so it only shows up in a host as "this plug-in has 0 classes".

## `Runtime::companion_for`

Reuses the same ARA factory under the association ID of another plug-in format.

The companion association ID is the name the host uses to pair the main factory with the
audio processor: VST3 uses the processor class name, CLAP uses the descriptor plug-in ID.
Both point at the same `ARAFactory` (unique per process, leaked until exit); only the pairing
name differs. Duplicating the factory would make the host see two ARA main factories, and a
single project could be paired twice.

## `Runtime::init`

### Why the lowest generation must be 2.0 Draft, not 2.0 Final

The ARA SDK comment on `ARAAPIGeneration` states which hosts use each generation:

- `kARAAPIGeneration_2_0_Draft = 3`: "supported by Studio One, Logic Pro, Cubase/Nuendo,
  Cakewalk, REAPER, Melodyne, ReVoice Pro, ..."
- `kARAAPIGeneration_2_0_Final = 4`: "supported by Pro Tools"

So 2.0 Draft is the generation real hosts use, Cubase/Nuendo explicitly included. Generation
negotiation failure is silent: the C ABI of `initializeARAWithConfiguration` returns void,
so the host cannot learn that we refused. The consequence is not "fall back to older
semantics" but `createDocumentControllerWithDocument` handing a **null** to the host. The
host does not check that null (Cubase 15 was observed writing fields through it and crashing
inside `araservice.dll` with a null pointer plus offset 0xB0, exception 0xc0000005 with
parameters `[1, 0xb0]`).

Therefore every generation a host may request has to lie inside the declared range, which is
[2.0 Draft, 2.0 Final]:

- Lower bound 2.0 Draft covers the real hosts listed above (including Cubase/Nuendo).
- Upper bound 2.0 Final is the generation we verified in practice and whose contract we
  actually honour. 2.3 requires state-change notifications through
  `ARAModelUpdateControllerInterface`; this plug-in never calls it (see `capabilities`
  below and the factory declaration tests).
- 2.X Draft ("used during 2.x development") is not a shipping generation and is excluded.

The library supports the range fully: 2.0 Draft takes the `generation < V2Final` vtable
branch (45 callbacks, including the head/tail extension). We do not enable any controller
capability that is specific to ARA 2 Final (`processing_algorithms`, `licensing`,
`audio_file_chunks`, `signal_preservation` are all unused), so the library's "capability
requires 2.0 Final" rejection is never hit.

### Why `REFLECT_TEMPO` must be advertised

The host supplies transformation flags **when creating each playback region**, and the
library checks them as a subset of the set declared here:

    if !self.factory_playback_transformations.contains(requested) { return null_mut(); }

A failed check silently returns null. The host then gets no region, so there is no clip and
no renderer receives `addPlaybackRegion`. Cubase 15 showed exactly this:
`sources=1 regionSequences=1 playbackRegions=0`, with no clip in the editor. The creation
paths for the source and the region sequence have no such flag gate, so they arrived as
usual.

Cubase ARA regions stretch with the project tempo and therefore carry
`kARAPlaybackTransformationTimestretchReflectingTempo` (1<<1). We used to advertise only
`TIMESTRETCH | CONTENT_FADES` (this bit was missing), so every region was dropped.

Why advertising it is honest: the SDK defines the flag as distinguishing strictly linear
stretching from stretching that reflects the tempo relation between the musical context and
the material. The stretch ratio of this plug-in comes from the region's declared
`durationInModificationTime / durationInPlaybackTime`. For a tempo-reflecting region that
ratio is the tempo relation computed by the host, so rendering by it is the result this bit
asks for. What we do not support is non-linear stretch markers, which ARA expresses
elsewhere and which the plug-in reports explicitly as "non-linear stretching unsupported".

Why we cannot keep rejecting: the cost of rejection is not "fall back to linear" but the
whole clip disappearing (the host gets a null region). That contradicts the plug-in's rule
of degrading explicitly per region instead of dropping silently. The model side already
follows that rule (`log_unknown_transformation_flags` leaves a trace, the mapping layer uses
the duration ratio); only this factory declaration went against it.

### The document-controller closure

- Each document controller gets its own model: one model per ARA document. Sharing one
  would let two documents contaminate each other's accumulated state (design 4.1: v1 is "one
  instance, one edit track").
- Why the `[ara] host requested a document controller` line is logged: it is the only step
  in the ARA handshake that the host initiates and that proves generation negotiation
  passed, since the library validates the negotiation result before calling this closure.
  If the line is missing, the request was silently rejected earlier (generation outside the
  range, or the host did not provide the assert pointer), and the host then holds a null
  controller.
- Change-notification channel: the host only stores the parts it knows have changed, and
  until now the plug-in never notified any persistent state change (`mark_*` occurred 0
  times in production code). Without this channel a host that stores only deltas loses data
  (`ARAInterface.h:2098-2099` and two more places restate this). The queue is delivered by
  the bridge layer in `notifyModelUpdates`; here only the handle is taken.
- Why the archive is registered here: the host carries plug-in state through the ARA
  `storeDocumentToArchive` / `beginRestoringDocumentFromArchive` calls when it saves or
  reloads a project. This capability had never been registered, so all four archive
  callbacks ended in `Unsupported`; on every save the host was told "plug-in archiving
  failed" and state was lost on reload. The provider is bound to the document session
  created by this closure, so there is no ambiguity about which document to serve.
- Why partial persistence rather than plain persistence: `PartialPersistence` covers both
  whole-document and filtered archives. If only whole-document archives were registered,
  any host save with a filter would receive `kARAFalse`, treat it as "plug-in archiving
  failed" and drop edits on incremental saves.
- Why the thread is read in the host-playback observer: the bridge calls this observer on
  the thread that **created the document controller**, and the guard of
  `PlaybackRequestHandle` compares exactly that thread. Both facts share the same origin, so
  they are stored together now; see `render::document::PlaybackEndpoint`.

### Why the advertised declaration is logged

Whether a host is willing to hand event content to this plug-in depends on these fields.
Cubase 15 created sources and track sequences but no region, and the log did not show what
we declared, so every investigation relied on guessing. `ARAFactory` is a packed struct, so
the fields are read by value before printing.

## `runtime`

Why a failed initialization is cached too: `OnceLock::get_or_init` runs once. A host may
query repeatedly because the plug-in is unusable; retrying the factory build each time would
be pointless and would flood the log.

## Tests

### `the_default_capabilities_advertise_no_analysis`

Invariant: by default no analyzeable content type is advertised. Why pinned: advertising a
capability we do not implement is a false declaration (same class as the earlier claim of
ARA 2.3 change notifications).

### `native_factory_advertises_exactly_the_transformations_it_honours`

Invariant: the advertised transformation set is exactly the set the plug-in can honour.

Why a regression here makes clips vanish: `create_playback_region` validates the host flags
against the advertised set. It used to answer a silent null region on failure, so the host
had no region and no renderer saw `addPlaybackRegion` (Cubase 15:
`sources=1 regionSequences=1 playbackRegions=0`). That path now accepts with degradation and
leaves a trace, so advertising one bit too few no longer loses a clip.

`REFLECT_TEMPO` (1<<1) is the bit every Cubase ARA region carries, since its stretch follows
the project tempo. The plug-in takes its stretch ratio from the declared duration ratio,
which for a tempo-reflecting region is the tempo relation computed by the host, so
advertising it is honest.

`CONTENT_FADES` is not advertised: it would hand boundary fades to the plug-in, which does
not render host-delegated fades (ARA gives two booleans but no length or shape; the two
`LOST_FIELDS` entries are really unavailable). Not advertising it keeps the host on its own
correct fade curve.
