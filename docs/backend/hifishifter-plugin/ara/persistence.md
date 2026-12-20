# persistence.rs

Source: `backend/hifishifter-plugin/src/ara/persistence.rs`

ARA document archive: hands the plugin's edits to the host's project archive channel.

## Why it exists

ARA's `storeDocumentToArchive` / `beginRestoringDocumentFromArchive` are the channel through which
the host carries plugin state when saving or reloading a project. The plugin used to register no
persistence capability (no `.persistence(...)` in the builder chain of `runtime.rs`), so all four
archive callbacks ended as `Unsupported` and returned `kARAFalse`: every save told the host "plugin
archive failed", and the state was lost on reload.

## Why it is not the only persistence channel

The plugin's edits are also persisted through VST3 `IComponent::getState/setState` (`encode_state` /
`restore_state` in `render/extension.rs`). Both channels carry the same `EditState`: VST3 component
state goes per component, the ARA archive per document. This module reuses the same encode and merge
logic.

## Why no routing table

`PluginBuilder` exists once per document controller (see the `document_controller` closure in
`runtime.rs`), so the provider gets the session of its document at construction. There is no ambiguity
about which document to serve and no shared registry is needed; guessing a "current document" could
write the user's edits to another track.

## `ArchivePersistence::restore_document`

The log line uses `Warn` through the limiter: it is the only evidence on a user machine of whether the
host really uses the ARA archive channel, which decides the fix (archive channel is not the VST3
component state channel). The limiter only suppresses repeats, not the signal.

## `ArchivePersistence::store_document`

When the document is gone there is nothing to store; an empty payload is returned and not a failure,
because the host reacts to failure by telling the user "plugin archive failed" and nothing failed.

## `PartialPersistence`

The host can save only the part "it knows has changed" (the filter of `storeObjectsToArchive` exists for
this, `ARAInterface.h:2979-2988`). Only the full archive used to be registered, so every filtered save got
`kARAFalse` and the host dropped the edit on incremental saves.

Why ids are remapped: persistentIDs are unique per document only; on cross-document import the host
requires archive ids to be mapped to ids in the current graph (`ARAInterface.h:2291-2294`). Merging by
archive id would hang parameters on a nonexistent key and lose them silently.
