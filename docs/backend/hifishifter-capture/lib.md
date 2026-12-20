# lib.rs

Source: `backend/hifishifter-capture/src/lib.rs`

Capture runtime: records audio that the host plays, by **project position**, into the
plugin's own timeline.

## Layers

| Layer | Module | Responsibility |
|---|---|---|
| Capture | `recorder` | Audio thread: writes fixed-length segments by project position, zero allocation, zero blocking |
| Storage | `store` | Take management, options, sidecar persistence, status readings |
| Projection | `timeline` | Non-audio thread: resolves overlaps, produces `TimelineState` |
| Persistence | `sidecar` | Writes segments as recoverable audio plus a manifest |
| Budget | `budget` | Process-wide PCM memory budget (shared with rendering) |

## Why it is host-agnostic

The only inputs are `recorder::InputBlock` (project position, frame count, sample rate, two
float planes, whether the host is playing) and `recorder::BlockContext` (which process
stream, transport phase). VST3 builds them from `ProcessContext`; CLAP builds them from
`clap_event_transport_t` / `steady_time`. The decision logic exists once; each format shell
only does one conversion.

## Relation to rendering

This crate does **not** know about rendering. It hands out data: `types::CaptureTape` (raw
tape), `types::CapturePcm` (source PCM) and `types::CaptureRegion` (1:1 playback interval).
Each format shell connects them to the render pipeline or gives them to the editor itself.

## Why `missing_docs` is allowed on several modules

These types used to be `pub(crate)` implementation details of the VST3 crate (with
line-by-line comments in the code). They became `pub` only so that both format shells can
share them. Requiring field-level docs for each of them would produce noise that repeats the
field names; the decisions that really need explanation are still documented where they are
made.
