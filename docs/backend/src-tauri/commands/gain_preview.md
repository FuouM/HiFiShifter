# gain_preview.rs

Source: `backend/src-tauri/src/commands/gain_preview.rs`

Instant audition command used while dragging a gain control.

## `set_gain_preview`

The channel deliberately does **not** take the timeline lock, does not checkpoint and does not
return a full payload: it only hands the gesture value to the audio worker. Reusing
`set_clip_state` / `set_clips_state_bulk` would clone the whole timeline, write undo and rebuild
the snapshot on every frame, dragging both UI and audio down. The authoritative commit still
happens exactly once, when the gesture ends.

## `set_gain_preview` (panic guard)

Sync commands run inline on the WebView IPC thread and a panic would abort the app across the
Win32 boundary (`docs/thread-model.md` rule 1). The current body does not panic, but the guard
is structural: new code must not rely on "happens not to panic". The `Result<(), String>`
failure shape turns a panic into an ordinary error string for this channel (`guard_command`
additionally logs the panic); the fallback is passed eagerly like the `json!` fallbacks in
`commands.rs`.
