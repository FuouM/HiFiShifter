# lib.rs

Source: `backend/hifishifter-host-link/src/lib.rs`

Host link: the **workspace handoff** between a host project and the standalone App.

## Why files and not a pipe

The predecessor of this crate was a Windows named pipe (the plugin as server, the standalone App as
client, JSON frames, a heartbeat discovery directory, a token). It turned "hand the project to another
program for editing" into a **realtime remote procedure call**, so concurrency, capacity, process
lifetime and platform were all forced to be answered by the **protocol**. None of those four really
needs a protocol:

- **Capacity**: the ARA path only sent embedded f32 planes and hit the 64 MiB frame limit; a long
  source meant the **whole import failed**.
- **Lifecycle**: the server lived and died with the plugin instance, so "closing the plugin window"
  meant "the link disappears".
- **Platform**: the pipe was `#[cfg(windows)]`, while the release matrix of the standalone App is
  macOS / Linux / Windows.
- **Concurrency**: the only question that really needs an answer is "did the host geometry change",
  and **only the host side can answer it honestly**.

The file system is naturally immune to these problems, so the transport layer is now the file system
itself:

```text
<workspace>/
  manifest.hfslink   host -> App: manifest (timeline + source registry + version + degradation report)
  audio/<hash>.wav   host -> App: source audio, content addressed
  edits.hfsedit      App -> host: user edits (only HiFiShifter's own fields)
  status.hfslink     host -> App: whether the last edit was accepted (written for success and refusal)
  .open              App-side open marker (one workspace never opens two editor windows)
```

## Why JSON is kept

`manifest` / `edits` are the **external contract**: third-party host extensions implement it, and
human readability has been validated repeatedly by third-party implementers (the readers of the pipe
era contract relied on it). The project file `.hshp` uses msgpack as an **internal** format; the two
need not be unified. Audio is the opposite: pure data, the largest, with no reason to be read, so it
goes as binary WAV (see `workspace`).

## Terms

- **Producer**: the side that writes `manifest.hfslink`: the ARA plugin, Capture recording and
  third-party bridges are all producers.
- **Consumer**: the side that writes `edits.hfsedit`; today only the standalone App.

The two sides **each write their own file**, so no lock, negotiation or token is needed.

## `FORMAT_VERSION`

The payload structure version. **There is only one version axis.**

Why not three: the pipe era had three unrelated version numbers (`PROTOCOL` /
`TIMELINE_SCHEMA_VERSION` / `EditState::CURRENT_STATE_VERSION`), of which only
`TIMELINE_SCHEMA_VERSION` really guarded payload semantics. A handoff is **one-shot and in a file**,
both sides can read the complete content, and one version number is enough; every extra version axis
is one more place where the increment can be forgotten.

A semantic change (a new required field, a changed meaning of an existing field) must increment this
value. A purely additive optional field does not need it.

## `MAX_COMPONENT_STATE`

The budget of the VST3 **component state**.

Why it has nothing to do with the handoff: the component state is part of the host archive (save /
undo snapshot / template) and must stay small, while workspace audio is a disk file with no reason to
obey this number. In the pipe era the constant was called `MAX_FRAME` and bounded three unrelated
things at once, one protocol constant acting as the limit of different matters. Now it bounds only the
component state and is named honestly.

## `AudioState`

The three states of **source audio** in a workspace.

Why three states and not "present / absent": the pipe era had only "embedded" and "file reference", so
any missing audio could only fail the **whole import**. Three states separate this: valid geometry with
temporarily missing audio is a state that **can be shown to the user**, not an error.

### `AudioState::Partial`

**Geometry valid, audio missing for now** (the host has not granted access yet / still capturing / disk
full). The consumer must keep the clip of that source, leave the audio slot empty and show it, rather
than failing the whole import or dropping it silently.

### `AudioState::Extern`

Only references a file of the host or the user, no copy into the workspace.

Why it is worth having: 4 minutes of stereo at 96 kHz is 184 MB. Copying is slow and uses disk, and the
file is usually in the user's project directory. The cost is that the workspace is no longer
self-contained, so the consumer must **mark it as an external reference** and warn that it breaks after
a move.

## `SourceKind::admission`

Which admission policy the consumer should use.

Why it is decided by `source_kind` and not by capability bits: ARA geometry is owned by the host, and
any entry that cannot be read means **our understanding of the host is wrong**, so silent degradation
would hide the error. A third-party bridge's timeline may be the extension's own bug, and failing the
whole import would leave the user with nothing. The two treatments are correct in opposite directions,
so there must be two policies.

## `Capability`

What the producer declares it **really will do**.

Why two fewer than in the pipe era: `Transport` / `TempoMap` of the pipe era were never granted by the
ARA plugin, so a client request was useless, and `Response.transport` was produced but had **no
consumer** on the App side. A capability bit that never tells the truth is worse than none: it makes
facts like "this host only gave the timeline" inexpressible. Realtime following of host playback is
**explicitly not done** (under the handoff model it is purely additive, see plan section 11.1).

## `Revisions`

Two **unrelated** generation counters.

Why two: `edits` is HiFiShifter's own edit generation (how many times a parameter curve changed),
`model` is the host model generation (how many times the host project moved). A host change must not
affect our edit generation, and our edit must not make a compilation of the host look "stale". Merged
into one number they can never be told apart again.

## `LossEntry`

One thing that **could not come in**.

Why structured and not a string: in the pipe era a skipped clip would **vanish** (not become an "empty
clip"), and the user only saw "skipped N items". Keeping the id and the reason lets the panel say
**what** did not come in.

## `LinkManifest`

### `LinkManifest::timeline`

Free JSON projection of `TimelineState`. Why still free JSON: the producer **may be a third-party**
host extension, while the type of `TimelineState` lives in the kernel. The protocol crate does not
depend on the kernel, and the value of that contract is exactly that it does not require implementers
to use Rust. The structure is guarded by [`FORMAT_VERSION`].

### `LinkManifest::host_geometry`

The projection of the host-owned geometry **at export time** (a positive list); sent back unchanged to
the producer for comparison at write-back.

Why the producer computes and the consumer sends it back unchanged: the geometry-ownership criterion
must answer "did the host timeline change". The consumer has only one copy, and besides `bpm` /
`project_sec` there are many float fields; making it recompute would turn any difference in
normalisation order or precision into a **false drift** (measured: the same `TimelineState` after a
JSON round trip differs in the last digit of `length_sec`, and `source_end_sec` can even go from `0.0`
to `9.07e-5`). With the producer computing and the consumer returning it unchanged, both sides of the
comparison come from the same computation.

Why it is opaque: its meaning is "what the producer will compare with", unrelated to the consumer.
The consumer must not interpret, modify or recompute it.

### `LinkManifest::diagnostics`

Read-only field diagnostics (renderer readiness, clip coverage and peaks).

Why it has a different fate than its pipe-era namesake: it was produced there but had no consumer on
the App side, a write-only line. In the manifest it has a place to be displayed (see plan section 10).

## `EditManifest`

The App -> host edit payload.

Why only these fields: the pipe era `Commit` carried a whole `TimelineState`, while the receiving
`EditState::merge` **read only two items of it**: `params_by_root_track` and the 5 fields of each
`Track` (`volume` / `muted` / `solo` / `compose_enabled` / `pitch_analysis_algo`). Everything else
(clip geometry, `bpm`, `project_sec`, `tempo_map`) was discarded. **Sending something you know will be
discarded and then validating it on the receiving side is pure waste and a pure source of
misunderstanding.**

### `EditManifest::host_geometry`

The projection of host-owned geometry when the consumer opened it (a positive list). Why the consumer
sends it back: the geometry-ownership criterion needs "what the host is now". The consumer has only one
copy and the producer holds the authority, so the criterion is computed on the producer side and the
consumer only hands in its reading at that time. The consumer's **live state** (background fake-stereo
folding, waveform backfill and pitch analysis all write it) can then never break through the criterion.

## `LinkStatus`

The producer's answer to the **last edit**.

Why success is written too: in the pipe era "commit succeeded" existed only in the reply of that
connection, and once the user closed the App they could never find out whether the commit had
succeeded. On disk, success and refusal are **equally visible** and can be rechecked.

## `error_code`

Stable values of `LinkStatus.code`.

Why in the protocol crate: the codes are **protocol promises** (only grow, never change). The
producer's emission point and the consumer's classification point both take them from here, so no side
changing the wording can drift; text is only for display.

### `error_code::ARA_NOT_BOUND`

The host never bound this instance to an ARA document (terminal).

Why it must be separate from `DOCUMENT_CLOSED`: the two used to share one sentence, "document closed",
so "the host never took the ARA path at all" was expressed as "the session has ended". The frontend then
suggested "close and reopen the plugin window", while reopening walks exactly the same path and gets
exactly the same error. That hint led the user to a remedy that **must fail**.

### `error_code::NO_RENDERABLE_CLIP`

For a continuous period there is no renderable clip: the host published an empty model.

Why it deserves its own code: this is not "render failure" but "the render input has stayed empty". The
two look the same on the status bar while the repairs are completely different (the former checks
budget/publishing, the latter checks the host model).

## `link_id`

Handoff identity: `<source_kind>:<host_label>:<doc_key>`.

Why it is needed: the consumer must attach edits to "one particular handoff". Host-side clip ids / track
ids are stable within a session but **not necessarily across sessions** (`ara/mapping.rs` recorded that
position-derived identities shift as a whole after the host deletes something). `link_id` records
"which handoff is this", so when the consumer reopens a project it can judge whether "my edit still
faces the same host project".

`doc_key` is given by the producer: the ARA side takes the signature of `TrackBindings`, the Capture
side takes the first take, and a bridge reports its own. It only answers "is it the same one" and does
not take on the duty of clip identity.
