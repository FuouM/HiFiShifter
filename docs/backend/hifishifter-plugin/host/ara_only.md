# ara_only.rs

Source: `backend/hifishifter-plugin/src/host/ara_only.rs`

The ARA-only edit backend: the host provides only ARA 2.0 and no native extension.

## Why it is a first-class backend and not an "all `None`" failure state

ARA already provides this identity path: `RegionSequence` plus regions give clip enumeration and
geometry directly, `read_source_pcm` gives audio, and the VST3 `ProcessContext` gives the playback
position. What is missing is only "write clip geometry back", and the ARA 2.0 contract **does not
allow** a plugin to change region geometry anyway. So this backend must be **honestly read-only**
rather than leave the timeline blank.

## Relation to the REAPER adapter

Both implement `EditorHost`. The REAPER adapter adds item GUIDs, write-back, split, import and so
on; this backend reports only what ARA can provide.

## `AraOnlyHost`

A stateless unit struct: everything it can offer (enumeration / geometry / audio / BPM) is already
given by the ARA document and the VST3 context, so the plugin caches no host handle. Stateless means
no lifetime, hence no "backend went stale" class of bugs.

## Test

The test pins the single source of "editing is read-only on non-REAPER hosts"; if identity or
capabilities were broken the frontend would offer write entries that must fail.
