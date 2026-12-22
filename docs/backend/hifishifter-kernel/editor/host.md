# host.rs

Source: `backend/hifishifter-kernel/src/editor/host.rs`

Editing-backend abstraction shared by the standalone app and the ARA plugin: which host this is
and what it can do.

## Why this lives in the kernel

The standalone app and the ARA plugin both need to answer the same question: what can the
current backend read and write? The plugin used to hard-code that judgement in the `Option`
bundle of `ReaperHost`, so "no REAPER" and "REAPER but a missing API" were indistinguishable and
both degraded to an "empty timeline". The **capability vocabulary and backend identity** now live
in the kernel, shared by both sides; each plugin backend implements them separately.

## Boundary

Only vocabulary and identity live here ([`HostKind`], [`HostCapabilities`], [`EditorHost`]).
**No host API calls**: those belong to each backend (the plugin's REAPER adapter, the ARA-only
backend, the app's file backend).

## Never branch on the host name

`EditorHost::app_name` is for diagnostics only ("which host are you"). Every capability decision
must go through `EditorHost::capabilities`. Host names are arbitrary strings and cannot be
enumerated.

## `HostKind`

Capability bits answer "is this API present" but not "which backend am I". The frontend needs the
identity to word the **read-only banner** and the history panel, and diagnostics bundles read the
backend kind directly.

### `HostKind::Capture`

It describes how the host hands audio to us: not per-region authorization (that is ARA), but
playing audio streamed in through the VST3 input bus. The plugin captures that audio into its own
timeline (the Capture path). Conflating it with "no backend bound yet" would make the frontend
show "session unavailable" in a **supported** configuration.

## `HostKind::clip_write_allowed`

It hangs on identity rather than only on a capability bit: the ARA 2.0 contract forbids plugins
from rewriting region geometry, so "ARA-only implies read-only" follows from identity, not from a
particular host missing an API. Expressing the two separately would make "ARA-only but the bit
mistakenly writable" a compilable state. Capture is the same: there is no host clip to write; the
material was recorded by us.

## `VsClipboardCapability`

Three states instead of a bool: "paste parameter lines" and "paste a whole project" are two
capabilities. The first writes only the plugin's own curves and holds on any host. The second
creates tracks and items and imports media, and holds only when the native extension is complete.
A bool forces a choice between hiding the whole entry on hosts where parameter lines work, or
offering a project entry that must fail on hosts that can only paste parameter lines.

## `HostCapabilities`

Fixed fields instead of `HashMap<&str, bool>`: capability bits are a compile-time contract. Adding
a capability should force every backend to state its position explicitly, rather than silently
reading `None` as "unsupported". A fixed field makes the backend that forgot it fail to compile.

### `export_audio`

Export only reads authorized PCM and writes a user-chosen file, so it needs no host write API and
holds on ARA-only hosts too. It is listed explicitly so the frontend `project.export` check has
**one source**. Previously the `project.*` prefix rule rejected it wholesale, which left `Ctrl+E`
dead.

### `export_data`

Separate from `export_audio`: audio export renders audio, while data export only writes
frontend-computed JSON to a file. The failure surfaces are completely different, and sharing one
bit would let audio-export problems hold back "JSON export works".

### `clip_reverse`

It must be its own bit rather than derived from `clip_write`. REAPER has no "reverse setter":
reverse is **structure** at the `<SOURCE SECTION MODE n>` level. Writing it needs
`Get/SetItemStateChunk` and a parsable source, whereas plain geometry writes only need
`SetMediaItem*Info_Value`. Either can be missing independently. One merged bit would let "can drag
a clip" read as "can reverse", and the user would hit an `unsupported` only after clicking.

### `take_pitch_bridge`

Pitch conversion needs to read points, write points and sort them: one API bundle. If any one is
missing the whole feature must be unavailable, rather than failing halfway after the click.

### `capture`

A capability bit rather than a constant "is this the Capture form". It answers a different
question from `HostKind::Capture`: identity says "which backend am I", this bit says "this path is
**currently usable**". On the Capture backend it can be `false`: recording cannot work when the
host never provides a `ProcessContext` (no project position). The frontend must then **disable the
button and explain why**, instead of leaving the user with a control that can be clicked and never
progresses.

## `HostCapabilities::ara_only`

- `transport` is true: the VST3 `ProcessContext` provides playback state and project time, is
  unrelated to ARA and is given by every host, so the playhead works on non-REAPER hosts.
- Export is true: it reads authorized PCM (`ARAAudioAccessControllerInterface` has **no role
  restriction** on reads) and writes a user-chosen file, touching no host write interface.
- The rest is false: ARA 2.0 forbids plugins from rewriting region geometry, and offers no
  host-level entry for item clipboard, track creation or import. On ARA-only these are an honest
  "none", not "not implemented yet": the frontend disables the matching controls instead of
  letting the user click into a string error.

## `HostCapabilities::capture_backend`

- `transport` is true, for the same reason as `ara_only`. For Capture it is also **the
  precondition for recording**: audio is aligned to the plugin timeline by `projectTimeSamples`,
  and without it the whole path does not work.
- `clip_geometry` is false while `ara_only` is true. This is the essential difference: an ARA host
  hands us region geometry (position / length / source window) that we merely cannot edit, while a
  Capture host tells us **nothing about clips**. The clips on the timeline are cut by us during
  recording, by continuity. Declaring true would make the frontend read geometry that does not
  exist.
- Export stays true, from the same source as `ara_only`: it renders our own PCM and writes a
  user-chosen file.
- The rest is false: no item clipboard, no track creation, no import, no host undo stack. The host
  gives us no clips, so these concepts do not exist there. This is an honest "none".

## `EditorHost`

A trait because the REAPER adapter and the ARA-only backend are two independent implementations,
chosen at plugin startup by whether the host supplies the native extension. The trait lets call
sites face only "the current backend" without knowing which API set sits behind it.

## Tests

- `ara_only_reports_read_only_geometry_but_keeps_observation` is the sole source of the
  user-visible promise "editing is read-only on non-REAPER hosts". If someone flips a write bit to
  true, the UI offers an entry that must fail. Reverse write-back is false on ARA-only because it
  needs `SetItemStateChunk`, and ARA 2.0 does not even allow region geometry edits.
- `capture_backend_captures_audio_but_owns_no_host_geometry` pins `clip_geometry == false`, the
  bit most easily written wrong (copying `ara_only()` gives true). The consequence would not be a
  crash: the frontend would read geometry that never existed, leaving an empty timeline with no
  explanation.
- `capabilities_serialize_in_camel_case`: the frontend reads the names in camelCase; a misspelled
  name means a menu that never appears, without any compile error.
