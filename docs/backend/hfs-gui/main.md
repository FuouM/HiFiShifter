# main.rs

Source: `backend/hfs-gui/src/main.rs`

`hfs-gui` is the editor rendering process.

## Why it exists

Measured: as soon as a GTK window is created inside REAPER's process, that process's painting
is wrecked altogether. The criterion is that `xwd -id <REAPER main window>` goes from 3.1 MB to
0 bytes, and even REAPER's own dialogs turn black. A window holding only a `gtk::Label` (no
WebKit at all) reproduces it.

So GTK and WebKit live in this process and only embed their own X window into the
`X11EmbedWindowID` given by the host; the host process touches not a single GTK symbol.

## Protocol

Talks to the host over stdin/stdout, one JSON object per line:

| Direction | Messages |
|---|---|
| host to this process | `eval` / `resize` / `focus` / `close` |
| this process to host | `ready` / `message` / `error` |

Why pipes and not a socket: the host has to spawn the child process anyway. A pipe naturally
carries the lifetime (when the parent dies the pipe breaks), needs no extra cleanup logic, and
leaves no litter in `/tmp`.

## `resolve_asset`

The rendering-process implementation of the same contract as `editor/gui/protocol.rs::resolve_asset`
on the plugin side.

Why a copy and not a dependency: hfs-gui is a child process in a separate workspace and does
not depend on the plugin crate. `bridge.js` is shared through `include_str!`, but a textual
contract cannot be shared that way, so it is aligned item by item here. Any change to the
criteria on one side must be mirrored on the other (kept honest by the plugin side's `protocol`
tests together with a consistency review of this function).

The `hfs-plugin://local/<path>` to file system path mapping follows that contract: reject
absolute paths, backslashes, NUL, empty segments and `.` / `..` segments, and after
`canonicalize` the result must still be inside the root and be a file.

Why it is not enough to block `..`: `Path::join` replaces the whole root when the path starts
with `/`, so `hfs-plugin://local//etc/passwd` would pass unchanged. The navigation allowlist
cannot stop sub-resource requests inside the scheme. A page being rewritable by injected
script is the threat model stated on the plugin side, and the rendering process is an extension
of it (round 5 review, P2-7).

The contract matches `editor/gui/protocol.rs::ORIGIN` (`hfs-plugin://local/`) on the plugin
side: the security boundary is scheme plus host, not the path. The URI is parsed by hand here
and the host segment must be pinned to `local`. The navigation allowlist only blocks
navigation, while sub-resource requests (fetch/img/script) from the page go straight to this
handler, so without the host check `hfs-plugin://evil/...` would still fetch files from the
bundle.

## `log_policy`

Writes the effective acceleration policy to the log: in an A/B run, "which one was actually
used" must not rely on memory.

## `main`: arguments

Why `args_os`: argv is raw bytes. A non-UTF-8 argument under an extreme locale or mount point
would make `std::env::args()` panic on the spot, before the "missing --root" diagnostic path
below, and the host would only see "the editor process exited" with not a single log line.
Numeric arguments can be converted lossily; `--root` and the bootstrap file path stay
`OsString`, so no UTF-8 assumption is forced onto file system paths. The host passes the window
id as hexadecimal (`0x60002c`), which `u64::from_str` does not accept with the `0x` prefix.

Why a missing `--root` is rejected right away: a missing argument leaves an empty path, and the
scheme handler would judge every request as "invalid path"; the page shows blank while the
rendering process is still alive and the host side sees no anomaly. It is better to fail at
startup with the reason stated (this crate has no `log` dependency, so it reports over both
stderr and a pipe message).

## `main`: GDK backend

The backend must be pinned first: whenever `WAYLAND_DISPLAY` exists in the session, GDK picks
Wayland by default. Then our `GdkWindow` is not an X11 window, so there is no XID and it cannot
be moved into the host's window by `XReparentWindow` (`gdk_x11_window_get_xid` would fail its
assertion outright).

## `main`: hardware acceleration policy

Why `OnDemand` and not `Never`: the timeline and the parameter editor each have a WebGL2
canvas, while the ruler, clip bodies and grid are DOM. `Never` forces software rasterization:
the DOM layer is translated immediately by rAF, but the canvas has to wait for a software
redraw to catch up, so while scrolling horizontally the ruler visibly separates from the
grid/clips/parameter lines and goes out of sync.

Why `OnDemand` still honours the original concern: it is WebKitGTK's default: use the GPU when
possible and fall back to the software path automatically otherwise. What the old `Never` wanted
to avoid was "assuming GL is available", and `OnDemand` never assumes that; it only does not
give GL up for nothing when it is available.

Default on (`OnDemand`), explicitly switchable. Both ends of the A/B were measured in the field,
and the conclusion is that neither can be dropped:

- `Never` (software rasterization): layers are intact when a tab is switched back, but many
  controls are misaligned and drift: the DOM transform and the canvas redraw are not in one
  compositing transaction, so the whole UI shifts while scrolling horizontally. This is worse
  than a blank panel: it makes every control untrustworthy.
- `OnDemand` (GPU): geometry is consistent, but after switching back to a tab only part of the
  canvas may remain.

The default is `OnDemand`: correct geometry is the floor, and a canvas dropping layers has a
definite fix (a visibility redraw, see `WaveformSurface` and the IntersectionObserver of the two
kernel hosts). `HFS_GUI_ACCEL=never` stays for comparison experiments.

## `main`: bootstrap injection

Why the bootstrap is serialized into a literal and then `JSON.parse`d: pasting the bootstrap
text straight into the JS source puts "payload" and "code" in one syntax unit. If any character
of the payload breaks the syntax of the whole script, what is injected is empty, and a
`UserScript` syntax error raises no error, throws no exception and leaves no trace; the only
symptom is that "the page does not see this global". The frontend's `getPluginHost()` then
silently returns null, and the whole app degrades to standalone. Serialized by serde into one
string literal, the payload is only data and cannot damage the script structure.

Why it is merged into a single script: the bootstrap is an entry condition of the frontend
(`getPluginHost()` returns null without it), so it must live and die together with the bridge.
With two separate `add_script` calls, the second one never took effect on a real machine (the
bridge's probe arrived every time, the separate bootstrap probe never once). Rather than keep
guessing why WebKit does not run the second one, it is merged into the one already proven to
run.

Why registration failure must be reported: when registration fails,
`window.webkit.messageHandlers.hfs` is undefined, and `postMessage` in the page throws a
`TypeError` that the frontend's own try/catch swallows. The symptom is "the UI shows but
nothing responds to clicks", and this is the only switch. On success it stays silent: one line
of noise per session buys no information.

Only strings are accepted in the message handler: structured values mean nothing here, and a
string is the only form that is byte-identical across the three links (see the reasoning in the
plugin's `protocol.rs`). Same as the plugin side's `install_messages`: every non-string is
dropped, because `to_str()` coerces by JS semantics (an object becomes "[object Object]"), and
without the check a malformed value would be taken as a message.

Why the bootstrap is added once more after the load finishes: the injection world of a
`UserScript` is not necessarily the same as the page's own execution context. On a real machine
`window.__HFS_PLUGIN_BOOTSTRAP__` was seen missing in the page while the bridge probe of the
same channel arrived. The frontend's bootstrap is read on demand (`getPluginHost()` reads the
global anew on every call), so arriving a beat late is still seen, and the load-finished event
is the moment in this chain that we still hold. It uses the same literal as the `UserScript`,
so the two places cannot give different payloads.

## `main`: window embedding

Why WM management is turned off only when embedding: override-redirect makes the window manager
leave the window alone entirely. When embedded in the host this is exactly what is wanted
(compare `embedded_ok` in the plugin side's `linux.rs`: it is set only after the embedding is
confirmed). With parent == 0 (standalone launch / debugging) it leaves a top-level window with
no WM management: no border, pinned at (0,0), not subject to placement or focus rules. Running
standalone keeps an ordinary toplevel.

## `main`: stdin thread

Host to this process: the stdin thread only parses. The real GTK calls must go back to the main
thread (Gtk objects are not `Send`, and moving a widget into a closure on another thread simply
does not compile; this is also why a channel is used here instead of calling
`idle_add_local_once` directly).

A pipe EOF without having received a "close" command means the host side is already dead: a
normal shutdown sends "close" first and then reaps this process (`ChildReaper` in
`editor/gui/linux.rs`), while a host crash sends nothing. stdin is the only lifeline between
this process and the host, and when it breaks the process should leave. Otherwise a whole GTK
loop with WebKit would be orphaned, with hundreds of MB of memory hanging under a dead host and
nobody to reclaim it. Reusing "close" is deliberate: the only correct action at that moment is
to quit the main loop.
