# writer.rs

Source: `backend/hifishifter-kernel/src/render_cache/writer.rs`

The disk-writer thread of the render cache.

## Design

- The render thread only does `send` (`std::sync::mpsc` is an unbounded queue) and is **never
  blocked by disk I/O**. A failed write is only counted in the statistics and silently degrades to
  "memory-only cache".
- A single thread writes serially: this avoids disk thrash from multi-threaded random writes and
  lets the capacity watermark be maintained without a lock.
- Capacity eviction and age-based cleanup run on the same thread: they are low-frequency I/O
  anyway, and serialising them keeps them from trampling writes.

## `the_writer_thread_starts_and_acknowledges_a_flush`

Why only this one test: everything else in the module depends on a real disk and global runtime
settings. `flush_blocking` is the **synchronisation point of the exit path**: when the thread did
not start (or died) it times out and returns `false`, and entries not yet on disk are lost. This
contract touches no disk and no configuration, so it is the smallest testable surface of the
module. It previously had zero coverage.
