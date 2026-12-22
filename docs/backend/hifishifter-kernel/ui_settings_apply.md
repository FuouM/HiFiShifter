# ui_settings_apply.rs

Source: `backend/hifishifter-kernel/src/ui_settings_apply.rs`

Applies `UiSettings` to the **process-wide** consumers.

## Why a separate module

These side effects were originally written only inside the app's `save_ui_settings`; the plugin
side had none of them. As a result, changing the "default stretch algorithm" in the plugin had no
effect at all (the value was stored, but nobody read it to update the stretch default), and the
same held for the inference device. That is not "a few missing lines" but **the same setting
behaving differently in two forms**: a switch the user can feel in the app is dead once inside
REAPER.

So the applying logic exists only once and both hosts call it. Who "owns" a setting is
independent of who "consumes" it.

## Why the return value is "changed items" rather than "success"

Applying itself does not fail (the worst case is a log line). What the caller really needs to
know is **which items actually changed**: only then is it worth invalidating render caches and
re-queueing background renders. `get_ui_settings` is a read path and is called frequently; without
this dedup, every settings read would tear down and rebuild all three ONNX sessions (a single
model takes 0.4 to 1.2 s to recompile on CoreML).
