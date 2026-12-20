# gui.rs

Source: `backend/hifishifter-clap/src/gui.rs`

The `clap.gui` extension of CLAP: hands the parent window given by the host to the **shared editor
stack**.

## Why only ABI translation lives here

All decisions of the embedded editor (WebView2 / WKWebView / WebKitGTK) live in
`hifishifter_plugin::editor::gui`: page protocol, command dispatch, native file dialogs, page
rebuild after a render-process crash, the 20 ms pump, module pinning and Tab focus. VST3's
`IPlugView` and this extension build **the same** `EditorView` (one Policy, one set of platform
primitives), so a fork such as "one command behaves differently in the two formats" cannot exist
structurally.

## Why the view is created only at `set_parent`

CLAP's `create` gives only the API name; the parent window arrives at `set_parent`, and the views
of all three platforms must be built inside a live parent handle (WebView2's
`CreateCoreWebView2Controller`, GTK's `GtkPlug`). Deferring creation by one step avoids writing a
parent-window migration path for "create first, attach later".

On platforms other than Windows / macOS / Linux `is_api_supported` honestly returns false and never
hands over a blank view.

## `clamp_editor_size`

Shared with VST3 (`hifishifter_plugin::editor::gui`). Why it is not defined again in the shell: size
is a product decision, not ABI knowledge. VST3's `IPlugView::constrain` once used 640..=16384 while
this side used 720..=4096 × 480..=2400, so one user dragging the same window got different bounds
in the two shells, while both comments claimed "this is the product's lower bound".

## `window_api`

Whether this API name is accepted: `Some(true)` = can embed into the host parent window,
`Some(false)` = only a self-built top-level window, `None` = unsupported.

Why Wayland also counts as accepted: CLAP's window API names are `x11` / `wayland`. On Linux there is
no public API to render WebKitGTK into an external `wl_surface`, so a Wayland session can only open
its **own** top-level window (`GuiFidelity::FloatingWindow`). VST3's `isPlatformTypeSupported`
already accepted `WaylandSurfaceID` on the same floating path; CLAP used to refuse outright, so one
user on a Wayland desktop got "this plugin has no UI" with CLAP and a working UI with VST3.

## `Slot`

Why indexed by plugin pointer: CLAP gui callbacks carry only `clap_plugin_t*`, and the view itself
is an `Rc<dyn EditorHost>` (not `Send`, owned by the host UI thread). A thread-local table gives
thread affinity and also guarantees that a view the host forgot to destroy is collected together with
`plugin.destroy`.

The instance link of the view lives as long as the slot (reused when the view is rebuilt). Why `Rc`:
size/show callbacks must take the handle out first and **release the `VIEWS` borrow** before calling
the platform primitive (`resize` dispatches `WM_SIZE` synchronously, which may re-enter this module).

## `create`

- Temporary probe, same name and meaning as VST3's `createView`: `HIFISHIFTER_NO_VIEW=1` produces no
  view at all, to decide whether "the host freezes" comes from this view implementation. Both formats
  must be separable by the same probe, otherwise "CLAP does not freeze, VST3 does" cannot rule out
  "no view was built at all".
- Why the link is built here and not a window: the parent window has not arrived. The link lives and
  dies with the instance, isomorphic to VST3's `IPlugView` holding the link before `attached`.
- A repeated create (the host did not destroy first) closes the old view first so two windows do not
  stack in one parent. The old slot is taken out of the borrow before it is dropped: the drop calls
  `DestroyWindow`, and the window procedure may call back into this module synchronously; doing it
  inside a `RefCell` borrow leaves a re-entrancy risk for the next person. `Drop` closes the window;
  the explicit call makes "close window" visible in the log.

## `forget`

Fallback cleanup on plugin destroy: when the host did not call `gui.destroy` first as the contract
says, the window and link must disappear with the instance (a window class left in an unloaded module
makes the next message a wild jump).

## `get_size` / `adjust_size` / `set_size` / `set_parent`

- The host-thread pump: the host calls view callbacks only on its own UI thread, which is the pump
  path that "depends on no extra host capability" (VST3's `IPlugView::getSize` calls the same
  function). `set_size` and `set_parent` do the same, since size negotiation is the most frequent
  entry point on the host UI thread.
- Temporary probe, same as VST3's `IPlugView::canResize`: declaring "not resizable" keeps the host out
  of the size negotiation loop entirely, to decide whether "opening the FX window freezes" comes from
  that loop.
- `adjust_size` must never return a fixed size: the host calls it while the user drags the border,
  handing the requested width and height to the plugin for "after adjustment". It used to write back
  960×640 unconditionally, so the window could **never grow or shrink** and the WebView never received
  a size change (the user report "the frontend does not update when I resize the window"). Now it only
  clamps and lets the size the user asked for through.
- `set_size` with an existing view hands the size to the shared primitive (it does `SetBounds` and
  makes the WebView reflow). It also gives one tick: the host is on our UI thread right now, and in
  floating form this is the only beat that comes back (VST3's `IPlugView::onSize` calls the same
  `host_tick`). Without a view yet, the size is recorded and used when `set_parent` builds the view.
- `set_parent`: the api string and the handle both come from the host; when NULL `CStr::from_ptr`
  reads address 0, a hard access violation that `guard_ffi` cannot catch (it only catches unwind
  panics) and the whole DAW process dies; keep consistent with the null check of `is_api_supported`.
  The host may re-attach the parent: close the old view first, then rebuild with the **same link** in
  the new parent. Both steps happen outside the `VIEWS` borrow because `close` calls `DestroyWindow`.
  The child window is created with `WS_VISIBLE` inside the host parent and becomes invisible when the
  host hides the parent.

## Tests

`adjust_size` must pass through the size the user asked for (only clamped to the legal range) when
the host drags the border; the old unconditional 960×640 meant the window did not move and the
WebView never got size changes.
