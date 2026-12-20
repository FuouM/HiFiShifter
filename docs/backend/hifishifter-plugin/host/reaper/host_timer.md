# host_timer.rs

Source: `backend/hifishifter-plugin/src/host/reaper/host_timer.rs`

Hooks the "host-side heartbeat" onto the tick of the host main thread: the marshal pump plus
periodic work.

## Why the host tick is needed

`IPlugView::getSize` / `canResize` / `onSize` arrive only when the host re-lays out the window.
While the editor is idle none arrive, yet editor commands may need the host thread at any time.
Measured: driven by view callbacks alone, nine out of ten marshal requests time out after 250 ms.

## Why periodic work lives here too

In the stand-alone process form (Linux `hfs-gui`) the GTK timer runs on the plugin's own thread
and must not touch host APIs, while `LinuxHost::host_tick` is a deliberate no-op (calling back
into the host from inside its `onSize`/`setFrame` callback stack freezes the host). The whole
class of work "host clock sampling / host Undo close / setDirty flush" therefore had no executor.
The host tick is the only entry that both reaches the host thread and is outside the re-layout
callback stack.

REAPER's `plugin_register("timer", p)` exists for exactly this: it attaches a `void(*)()` to the
main thread at about 30 Hz. That is more correct than any self-built thread because the callback
already runs on the thread we need.

## Why reference counting

Several plugin instances (one per track) share the same tick callback; the order of destruction
is undetermined and registration/unregistration must pair. Unregister only when the count hits
zero so that the first instance leaving does not tear down the others' pump.

## `tick` callback and `catch_unwind`

The callback enters through `extern "C"` and is called by the host. A panic crossing that boundary
aborts, i.e. the whole REAPER process exits. A panic inside a single task is already caught as a
"task failed" in `marshal::Ticket::run`; the extra layer here protects the pump itself.

Per-tick logging was removed: lines on tick 1 / 200 once proved the tick runs beyond a successful
registration. That was useful only while investigating; in steady state it adds two lines per
session and answers no new question. One line for "mounted" and one for "removed" is enough to
locate problems.

## `acquire`

Returns `true` only when this call really added a reference. `false` means the host refused or
the tick was mounted earlier; in both cases the caller must not decrement on drop. The distinction
matters because self-healing calls it repeatedly (see `NativeHost::ensure_host_timer`): if a host
refusal also counted a reference, after a few retries `live` would never return to 0, the tick
would still not be mounted and never be removed, a silent double error.
