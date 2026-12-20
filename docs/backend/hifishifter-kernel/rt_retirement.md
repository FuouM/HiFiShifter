# rt_retirement.rs

Source: `backend/hifishifter-kernel/src/rt_retirement.rs`

Lets the **publishing thread**, rather than the audio callback, take over the destruction of old
values.

## The problem

The audio callback and the command/render threads share snapshots (`EngineSnapshot`) and the
metronome click table through `ArcSwap` / `ArcSwapOption`. When the publisher swaps in a new
value, the callback's copy of the old `Arc` is only released when the callback itself notices that
"the generation changed", and at that moment it is often the **last holder**:

```text
worker: swap(new) -> drop(old)        // callback still holds old, refcount > 0, not freed
rt:     sees new generation -> drop(old)   // refcount hits zero -> destructor runs on the RT thread
```

`EngineSnapshot` holds an `Arc<Vec<EngineClip>>`, a `String` per clip and several `Arc<Vec<f32>>`
PCM buffers; the click table can have tens of thousands of entries. These destructors include many
atomic decrements and heap frees whose cost is not deterministic, and on the real-time thread that
is a source of pops and dropped frames. The real-time thread must not perform releases with
non-deterministic cost.

## Why not a lock-free retirement queue

That would need a new primitive, an overflow strategy, and an answer to "what if the queue is
full" (and when it is full the only option is to destroy in place, exactly what must be avoided).
The minimal approach is used instead: **the publisher keeps the values a little longer itself**.
The callback releases its reference within one audio block after a generation change, so as long
as the publisher keeps a value longer than "the next publish", the callback can never be the last
holder and the destructor naturally runs on the publishing thread.

## Cost

At most `keep` retired values are held extra (bounded). For snapshots this can mean a few extra
copies of rendered PCM, so `keep` is small. This is the trade-off between "no destruction on the
real-time thread" and "a bit more memory"; the former wins.

## Why the audio callback is not changed

This module does not touch the real-time path at all; not a character in the callback changes. The
fix happens on the publishing side only, so there is no risk of fixing an RT problem while
introducing a new one.
