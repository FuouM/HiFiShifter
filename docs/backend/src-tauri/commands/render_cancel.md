# render_cancel.rs

Source: `backend/src-tauri/src/commands/render_cancel.rs`

The cancel signal for one render round. It keeps render paths from reading and writing the raw
global flag directly and forgetting to advance the epoch. The module only provides this
cancel-signal infrastructure and knows nothing about rendering, caches or frontend events;
`commands/playback.rs` is currently its only user.

## Model

Foreground and background rendering are unified into one pass mechanism (whether background
pre-render is enabled only decides when rendering is triggered), so there is a single kind of
token: it tracks the raw value of the global `BG_RENDER_CANCEL` (now `RENDER_SCHEDULER.cancel`; the
epoch below is `RENDER_SCHEDULER.cancel_epoch`, see `crate::render_scheduler`).

## Why the epoch (`CANCEL_EPOCH`) is still needed

A boolean flag alone cannot answer "was this cancel issued before or after my round started?".
The cleanup and restart logic of background rendering does not guarantee that the flag is
always reset. For example, when a cancel request collides with the render thread finishing
(`was_active=true` but the thread has already run its cleanup), the flag stays set. In the
current unified model `start_background_render` resets the flag at its start, so the epoch is
kept mainly as a structural guarantee that "a new round ignores historical leftovers".
