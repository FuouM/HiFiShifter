# app_events.rs

Source: `backend/src-tauri/src/app_events.rs`

The app layer's event sink, the process-wide `AppHandle` holder, and the kernel host callbacks.

## Background

The few dozen `tauri::Emitter` calls inside the kernel modules (`state` / `pitch_clip` /
`recording` / `pitch_analysis` / `audio_engine`) were the only reason "the kernel cannot do
without Tauri". This module gathers two Tauri concerns into the app layer:

1. wrap `AppHandle` in the kernel's `EventSink`, for kernel modules to use;
2. keep a process-wide `AppHandle` accessor for the app layer itself, which still needs it for
   windows (`get_webview_window`), paths (`path`) and state (`state`): things that are **not just
   emitting events** and belong in the app layer anyway.

Migration direction: kernel modules read from `EventSink`; the app layer uses [`app_handle`]; once
both sides are done, the `AppState.app_handle` field can be deleted and `tauri::` no longer
appears on the kernel side.

## `install`

The kernel has its own process-wide sink (`hifishifter_kernel::events::events()`). Its call sites
are scattered over background threads and per-clip analysis threads; passing the sink down as a
parameter would pollute a dozen signatures, and a `tauri::AppHandle` in a signature is exactly why
the kernel could not leave Tauri.

## Kernel-to-host callbacks

Why not in `AppState`: `AppState` is the app layer's runtime container, while these callbacks
must be available at assembly time. A process-wide singleton is the same approach as `APP_HANDLE`.

## `AppHostCallbacks`

Why only these three things: measured, the one remaining **production** boundary violation in the
kernel closure was `pitch_analysis/schedule.rs` reaching into the background-render switch and
request function of `commands::playback`. After those became callbacks, pitch analysis no longer
knows `commands`, and the 6 app-layer modules in the kernel closure (`commands` / `recording` /
`search` / `system_clipboard` / `linux_clipboard` and the `commands` submodules) dropped out.
