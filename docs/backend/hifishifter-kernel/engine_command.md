# engine_command.rs

Source: `backend/hifishifter-kernel/src/engine_command.rs`

Command vocabulary between the kernel and the device layer.

## Why it lives in the kernel

Kernel workers (pitch analysis, render scheduling) must post commands to the device layer, while
the device layer (the cpal stream, `audio_engine/engine.rs`) is host-specific and stays out of the
kernel. The commands themselves are **pure data**, so they belong to the kernel: the kernel then
needs to know neither cpal nor Tauri.

## Why there is no `SetAppHandle`

That variant once put `tauri::AppHandle` into the command channel, which kept the whole enum from
leaving the app layer. The handle the engine worker needs is now taken from
`app_events::app_handle()` (already a process-level outlet), and the command channel is pure data
again.

## `EngineCommand`

- `PlayFrom { sec: None }` means "start from the engine's **real position in command order**": the
  position resolves only after the worker applied every earlier command (SeekSec / UpdateTimeline
  ...). The IPC thread's atomic read gives the stale value from before the unapplied commands; with
  a SeekSec still queued, starting from the stale value overrides that seek and drags the cursor
  back. The caller confirms the current session target is the timeline (a file preview's base is a
  file-domain offset and does not carry this semantics).
- The default-output-device change command with `force` skips the "identity unchanged, do not
  rebuild" check and rebuilds the stream once. The RT-side `err_fn` (`RtFault::StreamError`) and
  the retry after a failed switch both use it: after a device is unplugged the fallback device can
  have exactly the old identity, and comparing identities would never rebuild, which shows up as
  "the UI plays but the output is permanently silent".
- The DYN analysis request exists because `schedule_clip_pitch_jobs` needs the sender the worker
  holds, which the command layer cannot reach; and dynamics is a **mix-level** parameter that
  tracks without synthesis also need, so it cannot hang on the pitch scheduling (gated by
  `compose_enabled`).
- The pitch-analysis trigger exists because MCP `hfs_wait_ready(trigger_analysis=true)` must start
  real analysis jobs, not merely assemble the existing cache synchronously (per-clip analysis needs
  the worker's command sender).
- The render-result-changed command (sent by the render thread after each clip is written to cache
  or hits the cache with its key registered) is the **only** mechanism that releases "wait in
  place for rendering". It replaced the passive chain of "RT reports, an observer thread polls and
  compares, then triggers a rebuild", where a missed link left the wait hanging forever. In the
  push model the producer publishes, the worker swaps in the new snapshot, and the RT callback
  re-decides on the next block (advances once ready), so there is no observation window or timing
  race.

## Gain audition target layer

The audition frame finally stores the **absolute audible gain** per clip index, so 0 / negative
takes can be expressed directly; a delta is undefined at 0 and at inversion.

## Tests

Commands must be deliverable across threads to the device worker. `EngineCommand` is the only
kernel to device channel and the device layer lives on another thread; as soon as one variant
holds something non-`Send` such as an `Rc` or a raw pointer, the whole channel breaks.
