# rt_cell.rs

Source: `backend/hifishifter-plugin/src/render/extension/rt_cell.rs`

A published value that audio threads read without allocating, locking or freeing. It holds the MIDI
preview schedule (`ExtensionOwner::midi_preview`).

## Why not `arc_swap::ArcSwap`

`ArcSwap::load` takes a debt slot from a per-thread node that is heap-allocated on that thread's
first load. Every new host audio thread therefore allocated once on its first `process()`, and
`warm_audio_caches` cannot warm a thread it does not run on (the vst3 test
`process_outputs_the_snapshot_without_allocating_or_deallocating` failed when run alone for this
reason).

## Protocol

Same counters as `SnapshotPublisher`: a reader bumps `registering`, loads the current pointer, bumps
that entry's `readers`, drops `registering`. The non-realtime writer publishes a new entry and frees
a retired entry only when `registering == 0` and its own reader count is 0 (bounded spin; on timeout
it leaves the freeing to the next `store`). The value is dropped on the writer thread.
