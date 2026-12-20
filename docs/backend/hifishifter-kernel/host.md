# host.rs

Source: `backend/hifishifter-kernel/src/host.rs`

The exit through which kernel workers call back into the host.

## Why a separate exit

The kernel knows neither Tauri nor the ARA host, yet it needs to "say a few things outward":
(1) emit UI events (already `crate::events`); (2) trigger / query background rendering on the
host side; (3) later, deliver engine commands. This module carries the last two.

## Why this was a hard prerequisite

Measured: the only production-code boundary violation inside the kernel closure was
`pitch_analysis/schedule.rs` calling
`crate::commands::playback::{request_background_render, AUTO_BG_RENDER_ENABLED,
BG_RENDER_PITCH_PENDING}` directly. Once `commands` is pulled in, its own 196 `tauri::`
uses together with `recording` / `search` / `system_clipboard` / `linux_clipboard` come along:
6 of the 46 modules were there for this reason. Cutting this one edge brings the kernel closure
back to 39 modules.

## Why a concrete type with inherent methods rather than a bare trait object

It minimizes call-site rewrites: `crate::host::host().request_background_render()` has almost
the same shape as the original call.

## `host`

Why a process-level singleton: kernel modules sit deep in call stacks (the pitch-analysis
background thread, render-thread callbacks), and passing the entry down as a parameter would
pollute dozens of signatures. A process has exactly one host (either the Tauri app process or
the plugin process inside a DAW), so a process-level singleton fits the facts rather than being
lazy. It is the same approach as the `AppHandle` exit in `app_events`.
