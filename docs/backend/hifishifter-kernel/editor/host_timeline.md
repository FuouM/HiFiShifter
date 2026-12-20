# host_timeline.rs

Source: `backend/hifishifter-kernel/src/editor/host_timeline.rs`

Admission checks for external timelines. ARA and the bridge share one set of rules, and the
policy decides whether to reject the whole timeline or degrade item by item. The file also holds
the host-geometry ownership projection and its difference reporting.

## Why this layer exists

An external timeline is **untrusted**: it comes from the host or third-party extensions and may
have version drift, different field semantics or partial corruption. Gathering the checks into
one named function keeps the two sides from growing separate criteria. Diverging criteria were
the cause of the earlier "one 96 kHz source stops the plugin from opening" class of fault.

## Why two policies

The rules are the same; the handling differs:

- `Admission::Strict`: any invalid item **rejects the whole timeline**. This is the rule the
  standalone app's ARA import has always followed, kept bit for bit (the criteria match
  `super::host_pcm::materialize`).
- `Admission::Degrade`: **per-item degradation**. The bridge timeline comes from third-party
  code. If one bad clip failed the whole timeline, the user would only see "connection failed"
  without knowing which one; skipping it and reporting the reason lets the user act. It is the
  same discipline as the existing principle in `render/input.rs` ("one bad clip must not stop
  the whole timeline").

## What is not handled here

**Reverse** (`Clip.reversed` / `ClipTake.reversed`) is decided by `ReversePolicy` in
`super::host_pcm::materialize`: reject the whole call / isolate per clip / materialize as usual.
The **only implementation** of those three policies is on that side; judging it again here would
only fork the criteria.

## `sanitize_host_timeline`

Why it rewrites in place instead of returning new values: the caller then hands the same
`timeline` to `super::host_pcm::materialize`, and the `PcmView`s in `sources` borrow the PCM
planes the caller holds. Copying would be expensive and could not be borrowed.

`byte_limit` is the cumulative PCM byte cap (the same criterion as `materialize`). The embedded
form is bound by the 64 MiB frame limit; the file-reference form is not bound by frames, so the
caller supplies a larger limit as needed.

## `GEOMETRY_DIFF_LIMIT`

Why there is a cap: rejection reasons are for people. When one rule yields hundreds of
differences, listing them all carries no information; the first eight are enough to locate what
the user changed.

## `host_geometry_projection`

### Why a positive allow-list

The old criterion serialized the whole `TimelineState` and removed a dozen items by hand, which
expressed "these fields must not change" as "the whole state is equal". But `TimelineState` is the
standalone app's **live state**: background subsystems (fake-stereo fold scan, waveform / pitch
analysis, render-cache backfill) write to it even when the user has made **no edit**. Whenever a
written field was not in the exception list, the commit was rejected, and the error message
always accused "geometry / gain / name", unrelated to the actual cause. The allow-list turns the
criterion into "I know which fields the host owns, and compare only those".

### Why `bpm` / `project_sec` are not on the list

The host decides both unilaterally: on every export the plugin re-reads `bpm` from the host clock
and recomputes `project_sec`. A local change can neither be committed upstream nor represents an
"unsaved host edit", so including them would only create false failures.

### Why it lives in the kernel

Both sides need it: the **consumer** leaves a baseline on export, and the **producer** compares at
write-back. Two copies would drift, and drift shows up as "the gate gives different answers on
the two sides", the hardest class to trace. The criterion has one implementation.

### Why normalize by take instead of by the flat projection

The flat fields of a dragged clip are a **projection**; `takes` is authoritative. A host-side
"access switch" re-derives the timeline and changes when the flat fields get filled. It was
measured that, for the same host state, `source_end_sec` changed from `0.0` to `9.07e-5`, so the
criterion reported "nothing happened" as "you changed a host field".

The reverse direction (flat to take) was the old implementation; it treated the projection as the
truth and was the source of this jitter. After normalizing by take the criterion depends only on
the authoritative representation, regardless of when the flat fields happen to be filled.

## `geometry_differences`

On rejection, the only information the user can act on is this path list: saying "geometry
changed" is useless, while `clips[2].start_sec: 0.0 -> 0.25` is useful.

## `json_values_agree`

Why floats carry a tolerance: this criterion answers "did the host timeline change", not "are the
bits identical". The same `TimelineState` can produce floats that differ in the last bit through
different computation paths. Measured on one export, `length_sec` differed by 1 ULP between two
projections (`9.0702947845805e-5` versus `9.070294784580499e-5`). Reporting such noise as "you
changed a host field" was exactly the kind of false failure in the old implementation that the
user could not act on.

Why the tolerance is 1e-9: it only lets through values **far smaller** than any real edit. The
finest edit is one sample (20 us at 48 kHz = 2e-5 s), four orders of magnitude above the
tolerance, while ULP noise at the 1e-4 scale is only 1e-20 s, eleven orders below it. With huge
margins on both sides it neither hides a real change nor creates false failures.
