# timer.rs

Source: `backend/hifishifter-clap/src/timer.rs`

`clap.timer-support`: attaches the host-side heartbeat to the beat of the host main thread.

## Why it must exist

Editor commands must return from the page thread to the host main thread (`host::marshal`), and host
clock sampling, Undo settling and `setDirty` flushing must keep running **when idle**, while the size /
focus callbacks of `clap.gui` come only once when the host re-lays out the window. Without a beat, an
editor window that is never re-laid out stalls all of this work (symptoms: the playhead does not
follow, the project is not marked dirty, host write-back times out).

## Why it is the same as VST3's REAPER timer

What each beat does is the single implementation
`hifishifter_plugin::editor::host_main_thread_tick()`; this file only answers "where does the CLAP
beat come from".

## When the host lacks the extension

It degrades honestly: no beat is sent and success is not faked. The view's own 20 ms pump
(`WM_TIMER` in `gui/windows.rs`) still works, so the UI stays usable; only the periodic work "while
there is no view" does not happen.

## `acquire`

Registers this instance's beat (idempotent). A host refusal only logs one line and does not affect
activation.

Call site: `plugin.init`, not `activate`. The editor can be opened on an inactive instance, and the
delivery pump must exist before that (VST3's REAPER timer is likewise attached when the host adapter is
built). The unregistration point is `plugin.destroy`: deactivation is only a temporary state and the
window may still be open.

Returns `true` = the host accepted the registration (the beat is running); `false` = no timer-support
or the host refused, and the caller switches to hanging itself through `request_callback` (see
`request_main_thread`).

"No beat" is a real fault; routine notes are levelled by semantics and controlled by the user's
verbosity profile. It is also the hardest shape of "the playhead does not follow" to diagnose.

## `request_main_thread`

Asks the host to call us back on the main thread soon (`clap_host.request_callback`).

Why it is needed: `clap_plugin.on_main_thread` is called by the host **only after being requested**.
When the host has no `clap.timer-support` this is the only periodic source: after `on_main_thread`
finishes one beat it asks again, which forms a "self-hanging beat on the host main thread". With
timer-support it is not used: that path is more stable (the host calls back on a fixed period and
needs no re-request each time).

Thread: `request_callback` is marked `[thread-safe]`, so this function may be called from any thread.
