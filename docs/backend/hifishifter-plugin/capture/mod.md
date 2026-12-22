# mod.rs

Source: `backend/hifishifter-plugin/src/capture/mod.rs`

VST3 shell adapter over the capture runtime.

## Why the capture runtime is not in this crate

Start-of-play lag, stop pinning, loop wrap, segment sealing, sidecar recovery, timeline projection: the
input of these decisions is only "project position + block + is it playing", independent of whether the
host is VST3 or CLAP. The runtime therefore lives in `hifishifter-capture`, and the two format shells each
write a conversion-only adapter: VST3 turns `ProcessContext` into
`hifishifter_capture::recorder::InputBlock`, CLAP turns `clap_event_transport_t` into the same shape.

## What this adapter does

Call sites reference `hifishifter_capture::...` directly; nothing is re-exported here. It does two things:

1. Converts neutral shapes to render-side types: `CaptureTape` to `PlaybackSnapshot`, `CaptureRegion` to
   `AraPlaybackRegion`.
2. Command dispatch (`commands.rs`): it touches `ExtensionOwner` (process generation, synthesis requests),
   which really is VST3-specific.

## `snapshot_from_tape`

Why the same type cannot be used: the snapshot publisher (reader counting, retired buffers, budget refund)
belongs to the render pipeline; capture hands out only "the samples to publish and the coverage table". The
conversion is a pure field move and the budget reservation travels with the data.

## `TapeSamples for PlaybackSnapshot`

Why the implementation lives here: `PlaybackSnapshot` is a render-pipeline type while `TapeSamples` is an
abstraction of the capture runtime. This adapter is the only bridge there should be between them, the same
discipline as `snapshot_from_tape`: capture hands out data, the format shell only converts.

Why four fields suffice: the envelope needs "origin + two planes + coverage table"; reader counting, budget
reservation and content fingerprint belong to the publisher and have nothing to do with "where is this
block".

## `ara_regions`

Why fields can be moved one by one: the semantics are identical (seconds, in-source start, playback start,
no stretch, no fade), so the geometry validation at the render entry does not need to fork for capture.
