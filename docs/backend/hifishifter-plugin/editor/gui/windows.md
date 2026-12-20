# windows.rs

Source: `backend/hifishifter-plugin/src/editor/gui/windows.rs`

Windows primitives of the embedded editor: a child `HWND`, WebView2 and a 20 ms `WM_TIMER` pump.
The move from the old `webview.rs` was purely mechanical: the decision logic went to `client.rs`
unchanged, and what remains here is Windows-only work (create the child window, map the virtual
host to `Resources/frontend`, forward `WebMessageReceived` to the Policy). `ORIGIN` exists only
on Windows because WebView2 maps `hifishifter.invalid` to a local folder with
`SetVirtualHostNameToFolderMapping`; the WebKit platforms use a custom scheme (see
`protocol.rs`).

## `ORIGIN`

RFC 2606 reserves `.invalid` as a never-resolving TLD, so even a hostile DNS or proxy cannot
point this origin at a real site. It is only a namespace for the in-process
`WebResourceRequested` interceptor. Never change it to a registrable domain.

## `EDITOR_BACKGROUND`

Between controller creation and the first frame WebView2 paints a default white background; in
a VEGAS session (2026-11) reopening the panel showed white for several seconds against the dark
editor theme. The window class background and `SetDefaultBackgroundColor` use the same colour.

## `ParkedWindow`

Why park instead of destroy: creating a new WebView2 controller right after the previous one
closed took about 5.6 s in a VEGAS session (2026-11-22: every reopen, `createView` to
`page ready` was exactly 5619/5629 ms, with a white panel). The window, controller and page are
all reusable: the next `attached` is just another view of the same controller (the `EditorLink`
is the same `Arc`). Hiding the HWND under a message-only window and re-attaching it makes the
reopen instant and keeps page state (scroll position, expanded panels).

Why only the embedded form: a popup stands in for the host window tree and follows the host
geometry and visibility each tick; parking it would mean hiding a top-level window and turning
it back into a child, with a gain (ACID reopens quickly anyway) far below the risk. The popup
form is still destroyed and rebuilt.

`destroy_parked_windows` must run before `ExitDll`: parked windows are not in the host window
tree and the host will not destroy them, so `WINDOWS` would stay non-zero and `ExitDll` would be
refused forever (the module could not unload).

## The pooled environment (`ENVIRONMENT`)

There is exactly one WebView2 environment per process. Previously every view called
`CreateCoreWebView2EnvironmentWithOptions`: a session with 31 window opens meant 31 environment
creations, each launching (or taking over) a browser process and initializing a cache. A
WebView2 environment can be shared by several controllers in one process; the documented
constraint is only that one user data directory must not be opened by two processes. So only the
first creation was needed.

Side benefits: the browser process, HTTP cache and GPU shader cache are reused across windows,
and the automatic rebuild after a renderer death (`rebuild_page`) takes milliseconds.

It is `thread_local` because `ICoreWebView2Environment` is not `Send`/`Sync`; COM's apartment
model requires use on the creating STA, and all views are created on the host UI thread.

## `MAX_PAGE_REBUILDS`

A rebuild fixes occasional faults such as the renderer being OOM-killed. If the page dies again
at once every time (a reproducible crash), unlimited rebuilds give a permanently flickering
panel and an ever-growing log. After three, stop and tell the user to reopen the editor.

## `BROWSER_ARGUMENTS`

- `--enable-precise-memory-info`: without it `performance.memory` is blurred to 100 MiB
  granularity, so the watchdog sees only growth of 100 MiB or more, not the slope. It only affects
  environments we create.
- `--disk-cache-size`: per-profile disk cache cap. A single profile measured up to 115 MiB, and
  times the 147 profiles once accumulated that is 7 GiB. With an explicit cap one profile cannot
  grow that large even if the sweep fails.

## `HostContextScope`

Creating, moving and measuring a child window are all interpreted by Win32 in the awareness
context of the calling thread, while the embedding reference (the host parent window) has its
own context. When they differ the same numbers mean two different lengths. In ACID Pro 11 (125%
scaling, 2026-11) the `sfvstwrap` wrapper window is created on an unaware thread (parent at 96
DPI), its client area is virtualized to 96 space, and the aware host reserves space in physical
pixels. A child created with the `getSize` numbers is either enlarged again by 1.25x (overflow:
host scrollbars, right and bottom cropped) or shrunk (page margins).

Rule: follow the parent window, not "best awareness".

- Parent DPI-unaware (96 and an unaware context): switch to unaware. An aware child inside an
  unaware parent is an unsupported combination (observed 2026-11: wrong geometry and the content
  is still stretched by DWM). With one context, "parent size equals child size" holds. The blur
  remains, but it comes from the whole wrapper being stretched, a limit of the host bridge (the
  root-cause fix is the DllMain thread promotion in `host_identity.rs`).
- Otherwise (aware parent): switch to PMv2. An aware parent with a PMv2 child is a supported mix
  (VEGAS Pro: parent 120/system-aware, child PMv2, geometry and sharpness correct); PMv2 makes
  WebView2 render at `devicePixelRatio=1.25` with exact physical pixels.

A child's awareness context is fixed at creation and cannot change, so creation and placement
must happen in a context consistent with the parent. The host's own awareness policy is never
touched.

Thread-level, not process-level: the process/thread awareness policy belongs to the host, and
changing it permanently would change the scaling of the host's other windows.
`SetThreadDpiAwarenessContext` only lasts while the guard lives.

Escape hatch: `HIFISHIFTER_NO_DPI_AWARE=1` returns to the old "inherit the host context"
behaviour, the same pattern as `HIFISHIFTER_NO_ARA` (`host_identity.rs`).

`force_pm_v2` switches the thread to PMv2 without a host reference: a top-level popup's
awareness context is fixed at creation and must not follow the wrapper, because the popup has
its own DWM surface and renders in physical pixels (which is why it can be sharp).

## `wrapper_physical_client`

Coordinates are virtualized per calling thread. A PMv2 thread querying a DPI-unaware wrapper
gets its logical rectangle converted back to physical values, so "how large the wrapper really
is on screen" and "how large to make the popup" use one ruler.

## `dpi_popup_requested`

Off by default. A popup is top-level and not in the host window tree: it gives sharpness at 125%
scaling at the price of escaping host clipping and layout. In ACID Pro (2026-11-22) it covered
the host FX chain and preset bar and stayed in place when the host zoomed the panel. As a plugin
window that is less acceptable than the blur from DWM stretching the host wrapper: blur is a
uniform result of the host's DPI virtualization for all child windows, while covering host
controls makes FX unmanageable. So the default is an ordinary child window in the host parent;
users who want sharpness opt in explicitly and accept floating-window behaviour.

## `popup_scale_for`

ACID's `sfvstwrap` creates the wrapper in an unaware context while the host process itself is
aware. A child window cannot fix the blur whether it follows the wrapper (96 DPI rendering plus
a 1.25x DWM stretch) or forces PMv2 (geometry torn between two rulers: scrollbars and cropping),
because the root cause is that the wrapper's DWM surface is only 96 DPI and the child shares it.
A popup is top-level with its own surface and awareness context, the only form that can be
sharp when the wrapper is unaware.

## `monitor_scale_for`

`GetDpiForWindow` always returns 96 for DPI-unaware windows, exactly the shape of the ACID
wrapper, while DWM actually composes it at 125%. The monitor scale is a physical fact
independent of window/thread awareness; `GetDpiForMonitor` only answers calls made in a PMv2
context, hence the switch around the query.

## `context_reference`

When there is no host parent (floating forms) the child's own context is the reference, so the
guard behaves like "inherit". `GA_PARENT` rather than `GA_ROOT`: the reference is the layer that
directly wraps the child (an unaware wrapper in an aware host); the root's context cannot answer
how that wrapper interprets coordinates.

## `log_host_dpi_facts`

Both ACID symptoms come from the wrapper context disagreeing with the aware host, and only field
logs can show how far the fix went:

- Parent DPI 120 and parent context not PMv2: a system-aware wrapper in an aware host (the VEGAS
  shape); a PMv2 child is a supported combination.
- Parent DPI 96: the wrapper is DPI-unaware (the ACID shape), so the guard matches the parent.
  `loader-promote` tells whether the DllMain thread promotion (`host_identity.rs`) took effect
  before the wrapper was created.

## `profile_directory`

Not `%TEMP%` any more: disk cleanup can delete content under `%TEMP%` during a session, and
deleting the user data directory of a running WebView2 crashes it rather than merely losing the
cache. The local data directory keeps the lifecycle in our hands.

One directory per process rather than per view: WebView2 does not support two processes opening
the same user data directory (hence the PID), but several controllers in one process can share an
environment. Per-view directories piled up (41 directories, 838 MB measured) and were only
cleaned in `Drop`, so a force-killed host left them forever. Now one is reused per process and
`temp_sweep::sweep_step` periodically reclaims those of exited processes.

## `take_parked_window` / `park_window`

Reuse conditions, all required: same thread, same `EditorLink` (same host controller), embedded
form still wanted, and the parent DPI context equal to the one at creation. Non-matching live
entries stay in the pool (the host may switch back); only dead ones are destroyed. A window whose
link owner is gone (host destroyed the FX instance) is useless and is destroyed.

Parking exists because it avoids the 5.6 s cold start of a new controller right after a close
(see `ParkedWindow`). The page is told to stop rendering first and then hidden and re-parented,
so when the host destroys its parent window we are no longer in its window tree.

## `WindowData`

The window property rather than a global table: `WM_NCDESTROY` is the system destructor point
with the same lifetime as the window, so releasing the data there leaves no dangling table entry.

`popup_anchor`: the geometry reference of the popup form is the parent window the host gave to
`IPlugView::attached` (for ACID the `sfvstwrap` child), not the top-level ancestor. The top-level
ancestor is the whole host plugin window including FX chain and preset bar; covering its client
area covers host controls ("the plugin replaced the host window"). The reference must be the
rectangle the host left for the plugin; the top-level ancestor is only the popup's owner (z
order, follow minimize). The anchor lives in `WindowData` because the 20 ms timer only has
`WindowData` and the reference is a fact of the window.

The `Drop` order matters: close the policy layer first (undo host Undo bookkeeping, stop
outbound), then COM; otherwise late callbacks hit an already closed state. The user data
directory is not deleted there because it is shared per process (see `begin_browser`).

## `WindowsPort`

`bounds` caches the last (physical width, physical height, scale bits) given to WebView2:
`WM_SIZE` fires per pixel while the host drags a panel, and unchanged sizes should not call
`SetBounds`/`SetRasterizationScale` again (one cross-process COM call each). `attach` clears it
because a new controller must receive the bounds again.

`show_error` switches context because the box coordinates are interpreted per calling thread;
inconsistent with the wrapper it would be enlarged 1.25x exactly when the UI is already broken.

## `WindowsHost::attach`

Default form and why it is no longer a popup: the parent window given to `attached` is "the
plugin's rectangle", and a child window naturally follows host clipping, movement, scaling and z
order, the only reliable plugin-window form. The earlier default popup, used only for "unaware
wrapper plus scale > 1" (ACID `sfvstwrap`), traded a separate top-level surface for sharpness;
but top-level windows are not clipped by the host and do not follow its layout. In the field
(2026-11-22) it covered the host FX chain and preset bar and stayed put when the host zoomed the
panel, so users could not even delete an FX. That is worse than blur.

Ownership of the blur: with an unaware wrapper, DWM stretches the whole window tree (including
children) by the screen scale and every child form shares that surface. The plugin cannot fix
it; the host-created wrapper decides the surface DPI. Sharpness requires leaving the window
tree, and then it is no longer a plugin window. Hence host integration is the default and the
popup is only an explicit escape hatch (`HIFISHIFTER_DPI_POPUP=1`). The size must still match:
blur is tolerable, "content enlarged twice and the bottom/right unreachable" is not, so the
WebView raw surface must be given in window coordinates (see `content_geometry`) and DWM
stretches only once.

Child size discipline: `resize` and the 20 ms timer both fit the child to the parent client area
(`fit_child_to_parent`). The `onSize` numbers belong to the host's coordinate semantics and
overflow when the wrapper context differs; measuring the parent client area and `MoveWindow`
use one ruler. The timer fallback also covers hosts that rescale the wrapper without calling
`onSize`.

Initial size also comes from the parent client area: the negotiated `getSize` numbers are in the
host context and would be enlarged 1.25x by the system when the wrapper context differs (ACID:
aware host plus unaware wrapper), giving the host scrollbars and cropped right/bottom edges
seen in 2026-11. Measured under the guard context it uses the same ruler as `CreateWindow`; in
an aware host it equals the host numbers.

DPI facts are logged before creating anything so the ACID scrollbar/blur symptoms need not be
guessed (see `HostContextScope`). The reuse path is split off before `CoInitializeEx` and the
new client because it creates nothing (COM is already initialized on that window's thread).

## `WindowsHost::attach_popup`

The initial size is not `(width, height)`: those are negotiated by the host `getSize` in the
host coordinate semantics, while the popup is placed in physical pixels. The only correct
initial value is the physical rectangle of the host parent (plugin area) client area. The host
may not have fixed its size at attach time; then the negotiated values converted by the screen
scale approximate it and the 20 ms timer corrects it on the next tick.

The owner and the geometry reference must be separate. The owner is the top-level ancestor (the
popup follows host minimize/restore and sits above it in z order); the reference is the parent
window given to `attached`. In ACID that parent is the `sfvstwrap` child of a top-level window
that also draws the host FX chain and preset bar; placing the popup by the top-level client area
would cover host controls (reported by the user as "the plugin replaced the host window, I can't
even delete FX").

The popup forces PMv2 because it is top-level and its awareness context does not follow the
wrapper: PMv2 lets WebView2 render physical pixels at `devicePixelRatio` equal to the screen
scale and DWM no longer stretches, which removes the blur. Creation and placement must be in the
same context.

## `fit_child_to_parent`

Why the parent client area and not the host `onSize` numbers: they agree in the host's own
context, but in the mixed "aware host plus unaware wrapper" form (ACID) they are not one ruler:
the system interprets the `onSize` numbers under another context, so placing by them overflows
(host scrollbars, cropped right/bottom). Measuring the client area in the parent's context and
calling `MoveWindow` in the same context takes exactly as much as measured.

Why the timer also does it: `WM_SIZE` only arrives when our own window changes size; if the
host rescales the wrapper without calling `IPlugView::onSize` (or calls it after layout) the
child stays at the old size. The 20 ms empty check is two `GetClientRect` calls and
`MoveWindow` runs only on a real change.

## `content_geometry`

The only criterion: will DWM stretch this surface?

DPI-unaware window: content = window coordinates, scale 1. DWM stretches the whole window tree
by the screen scale. ACID `sfvstwrap` is like this: 1100x720 client area in window coordinates
is composed to 1375x900 on screen (125%). The WebView surface is part of that tree and its "raw
pixel" is a pixel in window coordinates, not a physical screen pixel. Giving it the 1375x900
measured in PMv2 makes the surface 25% larger than the window and DWM stretches again: content
enlarged twice, the status bar pushed out of the window and unreachable even when scrolled to
the bottom right (second ACID open, 2026-11-22). The scale stays at 1.0: an unaware window's own
DPI is 96 (`GetDpiForWindow` is always 96 for it) and DWM applies the screen scale outside the
window; multiplying by 1.25 again would enlarge the text once more.

DPI-aware window: content = physical client area, scale = monitor scale. The window composes in
physical pixels and DWM does not stretch. `USE_RAW_PIXELS` wants physical values, and the
rasterization scale is the monitor scale, so the page gets a CSS viewport of `physical / scale`
(first ACID open: 1100x720 physical gives 880x576 CSS).

The two window kinds give different meanings for the same `GetClientRect`, so `editor_geometry`
decides the awareness context first and only then whether to read physical values: the physical
value of an unaware window (1375x900 under PMv2) is exactly the one that must never be given to
the WebView.

Test `an_unaware_window_sizes_the_view_in_window_coordinates`: a regression for handing 1375x900
to the WebView, which DWM then stretches by 1.25x again. With the content surface equal to the
window, DWM stretches once: text returns to the first-open physical size and the bottom and right
are fully reachable by host scrollbars. In the aware test the two inputs differ on purpose so the
assertion can tell which one was chosen; in a real PMv2 window they are equal.

## `sync_popup_to_anchor`

Moves only when changed: `SetWindowPos` disturbs the window (messages, possible repaint) even
when the rectangle is unchanged, so an empty move every 20 ms is pure waste.

Visibility follows too: when the host minimizes or hides the panel, the popup is not in the owner
window tree and the system does not hide it automatically; without following, "the host window is
gone and the plugin still floats on the desktop".

## `try_update`

Window messages can arrive at any moment: when the host calls `setActive(0)` it reorders focus
while we may hold a borrow of `EditorClient` (for example calling the host from a callback and
the host synchronously returns focus). `borrow_mut()` would panic: two field `PANIC ...
RefCell already borrowed` log entries (11-22 17:43, 11-25 16:20) were this. `catch_unwind`
contained the panic but skipped the whole `WM_SETFOCUS` handling (`focus_page` did not run, so
the keyboard no longer reached HTML), and the panic hook logged a line each time.

Dropping the update is safe: these messages carry idempotent hints ("focus came back", "which
window had focus before"); one lost update does not make the state wrong because the next
message repeats it, whereas a panic in the host process costs the whole session. The regression
test pins just this: when the borrow is unavailable, skip.

## `window_proc` timer branch

Take the anchor before `client::tick`: `tick` may re-enter the host and destroy this window
(`WM_NCDESTROY` frees `WindowData`), and dereferencing `pointer` afterwards is a use after free.

Geometry follow: a popup is not in the host window tree and the host moving or resizing the panel
does not notify us, so it is placed back by the physical client area of the rectangle the host
left for the plugin ("move only when changed", see `sync_popup_to_anchor`). The embedded form is
a child in the host tree, so clipping and moving follow naturally, but its size can stay stale
when the host rescales the wrapper without `IPlugView::onSize`; the timer covers that with the
same criterion (`fit_child_to_parent`).

Rebuild before close: after a page process crash or OOM every post fails and the UI is a dead
picture. The only earlier remedy was to close the window; the user saw blank space and had to
reopen the plugin ("close and reopen fixes it"). Now the page is rebuilt first on the same HWND
(milliseconds, because the environment is pooled); only after the consecutive failure cap is the
window really closed, with the reason in the UI and the log.

`WM_KILLFOCUS`: `wParam` is the window about to gain focus, that is, whichever host area the
user clicked; "give the keyboard to the host" restores focus there (see
`EditorClient::previous_focus`).

`WM_SETFOCUS`: clears the "the host handles this key" bookkeeping. Returning to the plugin from
another window is the clearest moment for "I want the plugin to handle these keys". That
bookkeeping comes from a probe that only watches `playing` flips and can be polluted by a
project ending or loop wrap; without clearing it one misjudgement would block a key for the
whole session.

`WM_DPICHANGED`: an aware window moving to another monitor changes both the physical content
surface and the rasterization scale; an unaware window keeps scale 1.0 but its size is
renegotiated, so the surface follows. Child windows get `WM_DPICHANGED_AFTERPARENT`.

## `native_file_request`

It must be done on the platform side because the real disk path exists only on the WebView2
`AdditionalObjects`, a COM parameter, while the Policy accepts strings only. The rewrite happens
before the Policy, so "dropped file" and "path chosen from the menu" are the same command there.
Failure also uses the same receipt channel; the Policy does not know the Windows COM parameters,
so the error can only be formed here.

## `begin_browser` / `create_controller` / `rebuild_page`

The environment is process-level (see `ENVIRONMENT`), the controller is window-level; rebuilding
a dead page redoes only the controller.

When creating a controller on the pooled environment fails, that environment may have died with
the browser process. The page will not heal on its own, and "not dead" would mean the timer never
rebuilds, so the view is marked dead and the environment dropped; the next tick retries with a
new environment.

The port is attached only after the controller exists: before the page is ready, outbound
messages are queued by the Policy and without a port it cannot even judge "cannot send".

`rebuild_page` does not rebuild the window: the window is the rectangle the host gave us, whose
size and focus `IPlugView` manages; changing the HWND would replace a handle the host holds
without telling it. The controller is "who draws in this rectangle" and can change freely; the
user only sees a flicker. It does not rebuild the environment either: that is process-level and
rebuilding it would wait for another initialization.

`clear_error`: the error text is a `STATIC` child over the WebView; after a successful rebuild
it would stay on top, and the "recovered" UI would still look like error text, leaving the user
to conclude they must reopen the plugin.

## `sync_bounds`

The same client area has two lengths under the two awareness contexts: ACID's unaware wrapper
reports 1100x720 (window coordinates, DWM stretches to 1375x900 physical), an aware window
reports physical values. The WebView raw surface must be the same size as the window surface,
otherwise DWM stretches it again (content enlarged, right/bottom cropped). The single criterion
is in `content_geometry`. Both sides are explicit: `BoundsMode=RAW_PIXELS`, bounds from
`content_geometry`, and the `RasterizationScale` from it too, so the page viewport is always
`content / scale`, consistent with how the window is composed.

Old runtimes without `BoundsMode`: the client area as measured in the window context is passed
as is (the content surface for unaware windows, physical for aware ones); the scale cannot be
fixed explicitly but a known-good host is not broken.

Automatic monitor scale detection is off because `GetDpiForWindow` is always 96 for unaware
windows and detection would decouple the scale from window coordinates.

Logging only on first configuration or scale change: resize fires many times while dragging a
splitter, and one line is enough to diagnose "did the child follow, what surface did the WebView
get".

## `process_failed_kind` / `process_failed_reason`

Not `{:?}`: these are `windows-core` newtypes, and `Debug` prints
`COREWEBVIEW2_PROCESS_FAILED_KIND(5)`, a log that needs a lookup table; the names are for humans
and the ordinals can change with SDK versions. The OOM entry matters most: the user reported
"Out of Memory". Naming it separates memory exhaustion, crash and external kill at a glance, and
the three need different handling (reduce load, investigate the crash, or the host ended it).

## `configure_browser`

Dark loading background: until the first frame WebView2 uses the default white; setting the
editor theme colour (same as the window class) removes the white flash.

Initial bounds take exactly the `WM_SIZE` path: the raw-pixels plus explicit-scale decision must
exist once. Re-implementing `GetClientRect/SetBounds` here would bring back the "logical value
as physical" error on the second open (unaware wrapper). `sync_bounds` has an empty cache right
after attach, so one application is guaranteed.

Browser accelerator keys must be off: by default WebView2 consumes a set of keys itself (`F5`
reload, `F3`/`F7`, `Ctrl+F`, `Alt+Left` ...) and the page never receives `keydown`. `F1-F24` are
explicitly in the yield-key table: a user pressing F5 expects a host action, but what happens is
that the plugin page is reloaded (also clearing the frontend's "do not retry this session" latch,
so the same bug "sometimes heals itself" and is harder to find). Turning it off was chosen over
subscribing to `AcceleratorKeyPressed`: both reach the DOM, but subscribing requires maintaining
a whitelist of "keys the browser may handle" that would drift from the page's key table into two
copies; with it off all keys enter the page and the yield criterion lives in one place (the
frontend `hostKeyRelay`). Plan section 3.5.5 allows either. The member is on
`ICoreWebView2Settings3` (WebView2 1.0.864 and later), not the base interface.

Readiness gate (plan `4.3`): posts before navigation completes are dropped, so the Policy queues
first. `NavigationCompleted` rather than "script injection done": the latter only proves the
script is installed while the page is still parsing; the former is the reliable signal that the
listener is running.

`ProcessFailed` must be subscribed: it is the only explicit WebView2 signal that the renderer,
GPU or browser process is gone. Without it "page OOM-killed" looks identical to "the user did
nothing" on the plugin side (it had appeared 0 times in the repository, so the user's Out of
Memory left no trace in the log). It is also the trigger of the automatic rebuild.

Navigation failures are logged: they used to be completely silent, the UI stayed on the last
frame and a "blank page" could only be guessed at. The status code is the only reading that
separates "missing resource" from "renderer gone".

A successful navigation resets the consecutive rebuild count (the next fault gets three chances
again).
