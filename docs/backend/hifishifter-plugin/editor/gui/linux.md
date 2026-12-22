# linux.rs

Source: `backend/hifishifter-plugin/src/editor/gui/linux.rs`

Linux primitives: `GtkPlug` (XEmbed) + `WebKitWebView`. Of the three platforms this is the only
implementation that must handle "which thread GTK runs on", and GTK's iron rule is that every GTK
call comes from the thread that initialized it. VST3's `attached()` runs on the **host's** UI
thread, and whether the two line up depends on the host, so the decision is made at run time:

| Case | Decision | View thread | Reported `GuiFidelity` |
|---|---|---|---|
| A: borrow the host's GTK | GDK is already initialized in the process | host UI thread (the current one) | `Embedded` |
| B: start our own GTK | no initialized GDK | the single GUI thread this module creates | `FloatingWindow` |

## Why case B is a downgrade, not an equivalent

The pump is not on the host UI thread, so `flush_dirty` / `host_undo.tick()` can only be done by the
host's next `IPlugView` callback; the merge granularity of host Undo becomes coarser. The feature
works but semantics are lossy, so it must be visible (one log line).

## Why Wayland can only float

WebKitGTK has no public API to render a `WebKitWebView` into an external `wl_surface`, and a
`GdkSurface` cannot be attached to someone else's `wl_display`. So `WaylandSurfaceID` always uses
`FloatingWindow` (see `platform()` in `view.rs`).

## `remote`

The host-side proxy of the render process (`hfs-gui`). Measured: **creating any GTK window inside
REAPER's process** breaks that process's painting. The check is `xwd -id <REAPER main window>`
going from 3.1 MB to 0 bytes; even REAPER's own dialogs turn black, the host UI thread spins and all
input is lost. A window holding only a `gtk::Label` (no WebKit at all) reproduces it too. So no GTK
is touched here: the policy (`EditorClient`) runs on our own thread, the page lives in **another
process**, and the two talk with JSON lines over a pipe.

`helper_path` does not use `current_exe`: the plugin is loaded into the host, so `current_exe` is
REAPER's path; our .so path can only be found in `/proc/self/maps`.

The driver's panic guard must wrap the whole function body: `on_message` / `pump` run bare on this
thread and any panic (RefCell borrow conflict, indexing, ...) would unwind past `child.kill()` /
`child.wait()`, leaving the `hfs-gui` window on screen and the child as an unreaped zombie. The
panic is folded into a log and `ChildReaper` reaps the child on every exit path and removes the
bootstrap file. The bootstrap file name carries the view id: a second editor view in the same host
process used to share `hfs-boot-<pid>.json`, so the later writer overwrote the earlier one and the
earlier one's `remove_file` could delete a file the later view had not read yet, causing a viewId
mix-up and a permanent blank page.

## `create`

Preferred: the render process (no GTK symbol in the host process).

The `IRunLoop` probe only detects, it does not register. `IRunLoop` would let GTK run on the host
thread driven by the host timer, but it also requires handing Gdk's X connection fd to the host
(otherwise GTK receives no input and the window "draws once and freezes"). A wrong step on a real
host costs a frozen UI, while case B (private GTK thread + floating window) is degraded but works.
No local host provides `IRunLoop` to verify against, so only "does the host have this path" is
logged, to decide with real evidence later. A wrong IID only makes the probe constantly `false`,
which means case B: no crash, no silent behavior change. The probe is read-only: the interface is
released immediately and nothing is registered.

By default the host's GTK main loop is **not** borrowed. Measured: as soon as the editor window
appears the whole host freezes (CPU 13%, state `S`, our reply pump still beating every 20 ms, no
slow calls, and the same with a floating window, so it is not window reparenting). The one common
factor is GTK/WebKit on the host UI thread: the host's message pump is taken over by GTK event
sources and never returns to its own input handling. So the default is case B and
`HIFISHIFTER_GUI_HOST_LOOP=1` restores case A.

Case A needs nothing special because this crate enables gtk's `unsafe-assume-initialized`: gtk-rs
believes GTK is initialized on this thread and `assert_initialized_main_thread!` passes. The price
is that it no longer enforces thread discipline for us; `VIEWS` (thread_local) and
`LinuxHost::submit` (thread identity first) do.

Case B is a bet. The host may already have initialized GTK (`gtk3_initialized()` true);
`gtk_init_check` then returns TRUE and we build widgets on **our own thread**, strictly UB. But
borrowing the host's main loop froze the host, so the cost of this path is only "may be unstable".
Once it is confirmed stable the host's GTK should be replaced by something other than XEMBED.

GDK is pinned to X11 first: the host gives an **X11 Window ID** (`kPlatformTypeX11EmbedWindowID`),
while GDK **defaults to Wayland** when `WAYLAND_DISPLAY` exists (WSLg and GNOME Wayland sessions;
`gdk_display_get_default()` returned `GdkWaylandDisplay`). The Wayland backend has no notion of a
foreign window so embedding must fail, and it fails **quietly**: `gtk_plug_new` returns a non-null,
never-mapped widget with no error, so the user sees an empty panel. The choice can only be changed
when we initialize GTK ourselves; in case A we go floating (`attach_view` reports
`FloatingWindow`). Known trade-off: `set_var` races with concurrent `getenv` in a multi-threaded
process (unsafe in Rust 2024); it must happen in this process before in-process GTK init (the
remote path sets it in the hfs-gui child, where it is naturally safe), and the trigger is narrow
(embedded and variable unset).

No `Err` is returned when GTK/WebKit is unavailable: "no usable GTK/WebKit in this environment" is
an **environment fact**, not an error; the host should see an empty panel plus a searchable log
line. Real programming errors (null parent, wrong thread identity) still use `Err`.

## `shutdown`

Not joined to the end: `gtk_main_quit` only sets a flag, and if a GTK callback is stuck on a host
API at that moment a `join` would deadlock inside `ExitDll` with GTK's stack frames, far worse than
leaking a thread. So only wait for a "command received" ack and give up on timeout.

## `gtk3_initialized`

GTK2 also exports `gdk_display_get_default` (`libgdk-x11-2.0.so.0`), and Linux hosts (REAPER's
SWELL, Ardour plugin windows) may already have loaded GTK2 and opened its display. A naive `dlsym`
probe would say "GDK initialized", we would skip our own `gtk_init_check` and then drive a
never-initialized **GTK3** toolkit with `gtk_widget_*`; that does not error, it only yields an
unmapped window (an empty panel with nothing in the log). So the probe has two steps: `dlsym` finds
the symbol, then `dladdr` asks which library provides it and requires `libgtk-3` / `libgdk-3` in
the path. `dlopen(NULL)` + `dlsym` is used rather than link-time symbols because GTK must not be
initialized just to probe; `RTLD_DEFAULT` only looks at already loaded modules.

## `start_gui_thread`

`gtk::init()` is not called: with `unsafe-assume-initialized` it believes GTK is initialized and
returns without initializing. In case B we are the initializer, so `gtk_init_check` is called
explicitly (argc/argv may be NULL per the GTK docs).

## `tick`

Case B does not call `client::tick` because it touches host APIs and this may not be the host UI
thread; the host heartbeat (`client::host_heartbeat`, driven by `host/reaper/host_timer`) does the
host-side work. The watchdog logs one WARN when an entry running on the host UI thread exceeds
50 ms: "host hung" is hard to attribute (CPU not high, no X grab, but no refresh), and per-entry
timing is the only way to separate "we blocked it" from "it waits on something else". Beats are
counted because `g_timeout_add` on the host thread only runs while the host iterates the GTK main
loop; a slow host means a slow pump, the frontend reports "Backend invoke failed" and the UI feels
frozen, and the number separates "host not iterating" from "we are slow".

## `attach_view`

Embedding. Both alternatives were tried:

- `set_parent_window`: GTK3 refuses to realize (`widget->priv->anchored` assertion) and the widget
  never gets a `GdkWindow`.
- `GtkPlug`: maps, X side is fine (`IsViewable`, correct size and parent/child), but **WebKit
  renders nothing inside it**; `webkit_web_view_get_snapshot` shows it: `snapshot OK` in a toplevel,
  `snapshot FAILED: There was an error creating the snapshot` in a `GtkPlug`. The screen is black
  while every other check is green.

The working approach is to let GTK believe it manages a normal toplevel and move that window into
the host window at the X level: `GtkWindow(override-redirect)` + `XReparentWindow`. Measured:
`snapshot OK`, our XID shows up in `XQueryTree(host)`, WebKit draws.

Default is **not** to embed. `XReparentWindow` into the host window corrupts the compositor scene
under XWayland + a compositor (WSLg's Weston): the host stops repainting (black blocks when
dragging) and input is gone. Measured host CPU 13%, state `S` (waiting, not computing), our own
reply pump beating normally with no slow calls; so the stall is not our thread, **something else
was broken by us**. Until this path is proven reliable the default is a floating window (a normal
GTK toplevel left to the window manager); embedding is opt-in via `HIFISHIFTER_GUI_EMBED=1`.

The host window's geometry is used, not `request.width/height`: the host's `ViewRect` can be 0x0
("you decide") and our 1100x720 default is just "a large window". Either fails to cover the area
the host leaves, leaving a black border; the parent's real size is what must be filled.

The focus-related window hints were all removed. `accept-focus` only controls "focus when mapped";
to GTK our canvas is still a toplevel, so a click in it makes GTK run `gtk_window_present`, ask the
window manager for activation and take input focus from the host; after Weston/XWayland complied
the host stopped responding (and stopped repainting). A `Dock` type hint plus skip-taskbar/pager
were tried to make the window manager ignore the window; measured, they broke WSLg's compositor
scene (from then on **every** window returned no content, `xwd` returned 0 bytes even for REAPER's
own windows, the host's dialogs turned into black blocks, the process looked frozen). The window
keeps its plainest form.

Reparenting happens **before** `show_all`: showing first would let the window exist briefly as a
standalone override-redirect window in the compositor; Weston records it and after the move the
WM scene is permanently misaligned (host windows go black, black blocks when dragging, no reaction
to clicks). An unmapped window can be reparented and mapped afterwards, so the window manager never
sees it.

### Self checks

"`attached` succeeded + page loaded" is not "the user can see it". The worst measured shape: the
parent given by the host was never mapped, or our `GdkWindow` was created beneath it and never
mapped; the page loads, the log is all green and the screen is blank. The one-time self check logs
whether it is mapped, its size and whether the parent is visible.

The paint self check writes WebKit's own rendering as a PNG, because pixels inside the host process
cannot be read from outside: under WSLg (XWayland + Weston) `xwd` reads even REAPER's FX chain
window as pure black (`unique=1`), so "black screen" carries no information. `snapshot` is
independent of X compositing: a flat 1100x720 compresses to a few hundred bytes, a real UI to tens
of KB, so one number answers "did WebKit draw". The error text is logged on failure because a
failed `snapshot` means WebKit cannot produce a render, which is the black-screen mechanism.

### Rendering backend

Accelerated compositing is **off** by default. The plugin UI runs in the host process, whose GL/EGL
state cannot be assumed. Field evidence (Linux REAPER + WSLg): opening the plugin window makes
WebKit's EGL initialization fail with `libEGL warning: DRI3 error: Could not get DRI3 device` and
`Ensure your X server supports DRI3 to get accelerated rendering`. When accelerated compositing
cannot get DRI3 the failure shape is **not an error but a black screen**: the page still reports
load-finished and the log is green. With it off (CPU compositing) the same environment draws fine:
a standalone probe captured 1306 distinct colors and a recognizable toolbar layout from the same
bundle. It is not disabled on every platform because with a usable GPU acceleration is more
efficient and smoother, so `HIFISHIFTER_WEBKIT_ACCEL=1` turns it on and the log says which one is
used.

## `close_view`

Destruction is explicit: dropping the Rust wrapper only decrements a reference; as long as GTK
holds one, the override-redirect window stays in the compositor, a black rectangle over the host
that also eats clicks. It must be destroyed deterministically.

## `web_context`

Ephemeral: the plugin window's user data is per-process temporary (like the Windows per-process
profile directory); preferences persist through the backend config file and the WebView must not
write into the user's `~/.local/share`. The context is thread_local, not `static`: `WebContext` is a
`!Send` GObject and a `OnceLock` would require `Send + Sync`, which would be lying about a GObject;
one per view-owning thread also mirrors "GTK objects belong to one thread". The custom scheme is
registered as a secure context explicitly (the default is not, which makes APIs like
`crypto.subtle` unavailable; today's frontend does not use them, but leaving the trap would make the
next person believe "WebKit just cannot").

## `install_drop`

The URI list is converted to absolute paths and pushed to the page as an event; no bytes are
copied. This matches Windows' `import_native_audio_file`: after `native_drop` the page calls the
existing import command with a path. A WebKit `File` has no disk path (sandbox), so only the native
side can answer where the path comes from.

## Tests

`the_run_loop_iid_uses_the_platform_inline_uid_layout` pins the `IRunLoop` IID expansion:
`queryInterface` compares IIDs **byte by byte**; a wrong hex digit, or reading the four u32 words in
host byte order (the earlier code), does not crash but makes the probe constantly false, so case B
is chosen forever even though the host has the proper path, with nothing visible in the log. The
expected values come verbatim from `DECLARE_CLASS_IID` and are expanded per `funknown.h`'s
`INLINE_UID`: Windows is the COM layout (word 1 little-endian, word 2 split into two u16, words 3/4
big-endian), Linux / macOS are big-endian per word.
