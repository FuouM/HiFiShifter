# events.rs

Source: `backend/hifishifter-kernel/src/events.rs`

The kernel's outlet for events to the UI. The kernel does not know Tauri: hosts (the Tauri app,
the future ARA plugin) each inject their own implementation, and the kernel depends only on the
`EventSink` trait. That is the precondition for "the kernel can compile without Tauri".

Design detail: the method is deliberately named `emit` and the payload is a `serde_json::Value`,
so call sites migrated from `tauri::Emitter::emit` **can stay unchanged**; the change lands only
on "where does this handle come from".

## `Events`

Why a process-wide sink rather than just `AppState.events`: kernel modules sit deep in call stacks
(pitch-analysis background threads, per-clip analysis threads). Passing the sink down as a
parameter would pollute a dozen signatures, and call sites would degrade into the shape
`if let Some(app) = ...`, which is exactly why they cannot leave `tauri::AppHandle` today. There is
only one host per process, so a process-wide singleton matches the fact, the same approach as
`crate::host::host`.

## `Events::emit`

Silently dropped when no sink is installed (the kernel is used directly by unit tests and the
plugin, which have no UI). The payload is serialized by `serde`; on a serialization failure it
degrades to a `null` payload instead of dropping the event, because the event itself ("some root's
pitch line was updated") matters more than its payload.
