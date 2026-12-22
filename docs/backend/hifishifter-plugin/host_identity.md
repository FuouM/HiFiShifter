# host_identity.rs

Source: `backend/hifishifter-plugin/src/host_identity.rs`

Host identification: it upgrades "what the host calls itself" to an evidence chain. The
module collects evidence from the environment, ARA, the process image, the ancestor process
chain and VST3 `getName`, then picks the host name and switches the log to
`plugin-<format>-<host>.log`.

## What it solves

Before, `IHostApplication::getName` was asked once and the answer was used directly as the
host name. The four observed shapes:

| Host | `getName` returns | Result |
|---|---|---|
| REAPER | `reaper` | correct |
| VEGAS Creative Software family | `audio_plugin_scan_server_vst3_x64` during scanning, `sfvstwrap` at run time | cannot tell which DAW |
| FL Studio | `fruity-wrapper` | same |
| Cubase | `unknown` while loading, `cubase` in use | read only once, so it stays `unknown` forever |

Wrapper processes (`sfvstwrap` / `fruity-wrapper`) are an isolation layer the host adds
**on purpose**, so asking the host cannot work by design. The only way to recognise it is the
**process tree**: the wrapper's parent process is the DAW itself.

## Decision rule

All evidence is collected (no short-circuit) and the first entry that identifies a host wins,
in order of trust:

1. environment override `HIFISHIFTER_HOST_NAME` (escape hatch for unlisted hosts);
2. ARA host name (only when ARA is bound);
3. current process image name (`sfvstwrap.exe` / `fruity-wrapper.exe`);
4. ancestor process chain (near to far, at most 4 levels);
5. VST3 `getName`.

When a wrapper hits and an ancestor also hits, the **ancestor** is taken, because that is the
name users recognise. The wrapper itself stays in `evidence` only (`via` has a value only when
there is **no** product-level evidence).

## A wrapper proves the family, not the product

`sfvstwrap` is the VST host shell shared by the **whole** VEGAS Creative Software family
(VEGAS Pro, ACID Pro, Sound Forge, Movie Studio, ...), and `audio_plugin_scan_server_vst3_x64`
is likewise a component name shared by the family. Neither name contains a product name, so
all they prove is "belongs to this family". The product name can only come from **the real DAW
process in the ancestor chain** (`vegas180.exe` / `acidpro.exe` / `soundforge.exe` ...). When
the ancestors cannot be recognised, the family is reported as it is and never guessed as
VEGAS Pro.

## Why the evidence is kept

An unlisted host must be recognisable from evidence. Reporting only `unknown` leaves us
guessing when a user reports a problem; with the image and ancestor chain in the log, the next
release can add an alias line directly.

## `HOST_IS_VEGAS`

Process-level reading of "the host belongs to the VEGAS Creative Software family". It is a
global atomic because the audio thread must decide lock-free whether freezing the preview is
allowed; host identity is a process-level fact independent of any instance. Written once, only
on successful identification.

## `note_identity` log line

The host identity is a session boundary, and "who the host was recognised as" is the only
prior of the preview decision. The log file name in the field was
`plugin-<format>-unknown.log`; this line answers it directly.

## `hide_ara_entry_points`

Whether the VST3 component **hides** the ARA entry points (`IPlugInEntryPoint` /
`IPlugInEntryPoint2`) from this host.

This is the first decision in the module that **branches** on the host. It does not contradict
the module-level rule "never branch on host name": that rule targets **editor capability**
(an unseen host must remain fully usable), while this one gates **load compatibility**: once
the scanner marks the plugin as ARA, this family's bridge refuses to load the module at all,
and the plugin degrades from "ARA missing" to "completely unusable". It is the same kind of
decision as the CLAP side refusing REAPER's private ARA draft ID
(`docs/host-extension-boundary.md` section 3.1): the host evidently cannot handle what the
specification has us offer, so the specification yields to "it can load".

### Evidence chain (ACID Pro 11.0.2.21 x64, field investigation 2026-11)

1. The scanner probes the component for `IPlugInEntryPoint` and `IPlugInEntryPoint2` as the
   ARA SDK specifies, and on a hit marks the plugin as ARA (the family's plugin cache file
   `acidpro_bridgeaware_plugincache_x64.xml` records `isAra="1"`).
2. When the plugin is added to a track, the family's shared VST3 bridge (`sfvstwrap.dll`,
   inside the host process; the error code's immediate appears only in the
   `sfvstwrap` / `sfvstserver` binary pair) takes an **ARA-specific path**: it first opens a
   boost::interprocess shared memory named `plugin_finder_shared_memory` for validation. That
   mapping **does not exist** in ACID Pro 11 (a race capture of about 48.78 million
   `OpenFileMappingW` calls over 1.8 seconds before, after and during the add attempt got 0
   hits).
3. When the open fails, the bridge returns the error code immediately (the dialog text
   "message missing" is the fallback format used when the code has no entry in the message
   table), and the plugin module is **never loaded**: zero sessions in the engine log, zero
   `OutputDebugString` output from the shim, and no `sfvstserver` process is started.
4. It is independent of the plugin content: changing the cache record's version field 0 to 1
   with the binary untouched reproduces the same error; changing the cache record to
   `isAra="0"` makes the same plugin load normally and the capture workflow fully usable.
5. The ARA plugins bundled with ACID Pro 11 (Melodyne, acidFX MorphPad) are carried by a
   **custom integration class** in the main program (RTTI shows `MelodynePluginView` /
   `FXPadPluginView`) and do not use this generic path; officially ACID's ARA2 is the Melodyne
   integration.

Conclusion: the host-side infrastructure is missing and nothing can be fixed on the plugin
side. The entry points are exposed only by the **component's** `queryInterface`, so hiding
them from the family makes the scanner record `isAra="0"` and the plugin loads as an ordinary
insert. Only the VEGAS family is covered (`is_vegas_family`): true ARA2 hosts such as REAPER /
Cubase / Studio One are unaffected; Samplitude / Sequoia do not fall into this check (they do
not use the `sfvstwrap` shell). Sound Forge has the same shell and bridge and is hidden along
with the family; its ARA2 "yes" in the documentation table was never verified.

## `ara_entry_points_hidden`

Priority: `NO_ARA=1` is a global kill switch and beats everything; `FORCE_ARA=1` only
overrides the family gate (leaving a door for future MAGIX versions that fix the bridge and for
field debugging); when both are 1, **hide** wins: explicit off beats explicit on.

## `HOST_APPLICATION_NAME`

The host's **self-reported** application name (VST3: the latest result of
`IHostApplication::getName`).

Why it is stored separately: the most useful fact in a bug report is "which host are you in",
and until now that fact only lived in a vtable slot that was **declared but never called**.
It is stored for the evidence chain and the diagnostics bundle to read.

Why it lives in the shared layer and not the VST3 shell: the ARA binding path
(`render/extension/binding.rs`) also reads it during the binding window, while only the VST3
shell (the `IHostApplication` handshake) writes it; CLAP has no matching interface and does not
write. The reading is a process-level fact, the writer is a format detail.

Why it must never be used for branching: branching on host name would turn "a host we have not
seen" into unusable; every difference must be decided by capability probing (`BootstrapFlags` /
the Option bundle of `NativeHost::from_context`).

## `resolve_and_record`

Collects all evidence, decides the host and switches the log to
`plugin-<format>-<host>.log`.

Why it lives here and not in a shell: process evidence (image name, ancestor chain,
environment variables) is format-independent, while **appending** evidence is a format fact:
the VST3 shell can append [`EvidenceSource::Vst3Name`] after `IHostApplication::getName`
returns, while CLAP has no such interface and only supplies process evidence. Both shells
call this **same** resolve-and-record flow, so the host part of
`plugin-<format>-<host>.log` has one criterion.

Why it may be called repeatedly: Cubase only gives `unknown` while loading, and the real name
arrives later. When the first call gets nothing it stays `unknown`, and a later call (the
first `process`) resolves again; once a non-`unknown` result is obtained it is no longer
recomputed, otherwise the log file name would flip back and forth (`note_identity` reports
only the first time, `note_host_application` switches only when a name is obtained).

## `resolve_and_record_host_identity`

Why it is public: the shell's `lib.rs::resolve_host_identity` degrades to a forward to this
function; the orchestration (collect, resolve, record, switch log) exists in one copy only.

## `HOST_ALIASES`

Substring matching (lower-case, extension removed); adding a host means adding one line.
Substring rather than equality because variants such as `vegas180.exe` / `VEGAS Pro 21` /
`FL64.exe` must hit the same entry.

In the VEGAS Creative Software family the product name can only be given by each product's
own executable name; the family's shared shell and scanner are **not** in this table, see
`FAMILY_MARKERS`.

## `WRAPPER_MARKERS`

Wrapper processes are an isolation layer the host adds on purpose, and the display name must
come from the ancestor. Only real isolation layers go here: `sfvstwrap` is the VST host shell
of the VEGAS Creative Software family, `fruity-wrapper` is FL Studio's.

## `FAMILY_MARKERS`

Family-level markers: **one name shared by several products of a family**, so they only prove
"which family".

Why they are separate and not in the alias table: the alias table's values are **product
names**. Before, `sfvstwrap` mapped directly to "VEGAS Pro", so ACID Pro / Sound Forge / Movie
Studio users saw VEGAS Pro in the log, a conclusion the evidence cannot support. These names
carry no product information; the product can only come from the real DAW process in the
ancestor chain, and when that is missing the family is reported as it is.

Why `fruity-wrapper` is not here: that shell is FL Studio's own and no sibling product shares
it, so it stays in the alias table and is reported by product.

## `resolve_identity`

Decides the host from the evidence chain; the order is in the module docs. When a wrapper hits,
**keep looking for an ancestor**, because a wrapper only says "whose shell am I in" while the
user wants the name of the DAW inside the shell.

## `process_evidence`

Collects this process's evidence (everything except the ARA and VST3 names). Done once and
cached: the process tree does not change during a session (a DAW does not change parent), and
one enumeration walks a Toolhelp snapshot. After caching, re-resolving (Cubase's "unknown while
loading") costs one string comparison.

## DPI promotion of the VEGAS family wrapper layer (DllMain stage)

Field facts: in ACID Pro 11 (125% scaling) the wrapper window that hosts the plugin editor is
created on a DPI-unaware thread (measured at the attach point: `parent-dpi=96
parent-unaware=true`, while the host main UI is aware; in screenshots ACID's own UI is sharp
and the whole plugin panel is blurry). Everything inside an unaware window is first rendered at
96 DPI and then stretched 1.25x by DWM as a whole: that is the "blurry plugin panel". The
aware host reserves space for the wrapper window in physical pixels while the wrapper window
virtualises the numbers, so both sides speak a different length: that is "overflow = scroll
bar + right/bottom clipped".

Why the thread is promoted in `DllMain`: the wrapper window lives in the same process as the
plugin module (`sfvstwrap` inside `acidpro.exe`), and it is too late if the window was created
by **the thread that loaded us earlier**. But when the wrapper first calls `LoadLibrary` and
then opens the window (typical order: load the plugin, ask `getSize`, then create the window),
switching the **loading thread's** context to PMv2 in `DLL_PROCESS_ATTACH` puts the wrapper
window and child windows created afterwards in the aware context: same scale as the aware
host, no stretching (sharp), no virtualisation mismatch (no overflow). For a thread that is
already aware (VEGAS's system-aware wrapper layer, measured to work fine) nothing is done:
what works is left alone.

Why only the VEGAS family: the same discipline as `hide_ara_entry_points`: this is a **load
compatibility** gate, not an editor-capability branch. Making the loading thread of an
arbitrary host change its context permanently would overstep; only the family wrapper layer
(`sfvstwrap`), pinned by field evidence to the shape "unaware wrapper + aware host", is worth
it.

Escape hatch: `HIFISHIFTER_NO_DPI_PROMOTE=1` disables the promotion and returns to the
wrapper's native behaviour.

## `promote_wrapper_thread_dpi`

Called at the `DllMain` stage: promotes a DPI-unaware loading thread to PMv2 (VEGAS family
images only).

It makes only three kinds of calls: process image name query, this thread's context query and
context set. All are unsynchronised flag operations in kernel32 and are safe under the loader
lock (no COM, no thread synchronisation, no other DLLs). The result only lands in an atomic;
logging is deferred to the attach point (`log_host_dpi_facts`) because file I/O inside
`DllMain` is a loader-lock accident. The process image name (`GetModuleFileNameW(NULL)`) is far
lighter than a Toolhelp snapshot, which matters because this runs under the loader lock.
