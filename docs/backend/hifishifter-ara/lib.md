# lib.rs

Source: `backend/hifishifter-ara/src/lib.rs`

The ARA document model of HiFiShifter: the graph accumulated from host callbacks becomes a
`TimelineState`.

## Boundary

This crate knows only the **semantics** of ARA (sources, modifications, region sequences,
playback regions) and the kernel timeline. It knows no format ABI: there is no `ARAFactory`, no
`ProcessContext`, no `clap_process_t`. The format shells turn host callbacks into a
`mapping::AraDocument`; the mapping exists exactly once.

## Why it is a crate of its own

The mapping decides where a host item lands on the timeline, at what rate it plays and which
fields are lost. If VST3 and CLAP each had their own copy, users would see the same project with
different clip positions in the two formats. That kind of error cannot be found by tests and is
only discovered by users in the field.
