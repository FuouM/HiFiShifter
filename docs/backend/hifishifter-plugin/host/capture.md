# capture.rs

Source: `backend/hifishifter-plugin/src/host/capture.rs`

The Capture edit backend: the host gave no native extension and did not bind this instance to ARA.

## Why it is a first-class backend

It is a **supported** shape, not a failure state. The host streams the playing audio through the
VST3 input bus into the plugin, and the plugin aligns it to its own timeline by
`ProcessContext::projectTimeSamples`. After that everything works as usual: tuning, rendering,
export.

## The one essential difference from `AraOnlyHost`

An ARA host hands us region geometry (position / length / source window) that we are merely not
allowed to change. A Capture host tells us **no clip at all**: the clips on the timeline are cut by
the plugin from continuity at recording time. Therefore `clip_geometry` is `false` on this side
(see `HostCapabilities::capture_backend`).

Both backends implement `EditorHost` and both report "can listen / render / tune / export"; the
difference is concentrated in "where clip geometry comes from", so the capability bits are the only
place that needs to fork.

## `CaptureHost`

A stateless unit struct for the same reason as the ARA-only backend: everything it needs lives
elsewhere (material in `hifishifter_capture::CaptureStore`, playback position in `ProcessContext`,
project rate in `setupProcessing`), so it has no lifetime and no "backend went stale" bugs.

## Test

`!clip_geometry` is pinned. Copying `ara_only()` would write `true`, and the consequence is not a
crash: the frontend would read a host geometry that never exists in the Capture shape, showing an
empty timeline with no explanation. The assertion makes that copy fail at test time.
