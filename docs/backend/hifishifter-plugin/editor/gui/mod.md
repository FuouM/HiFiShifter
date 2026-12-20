# mod.rs

Source: `backend/hifishifter-plugin/src/editor/gui/mod.rs`

The embedded editor view has three layers (Policy / Port / Primitive), the same shape as
`host_key_relay`:

- `client.rs`: Policy. Validation, routing, receipt pump, budgets, undo gate, event queue. No `cfg`.
- `port.rs`: Port. The two traits `EditorPort` / `EditorHost` plus `GuiFidelity`. No `cfg`.
- `protocol.rs`: pure functions. Message shape, asset paths, MIME, navigation allow-list. No `cfg`.
- `windows.rs`: primitive. Child HWND plus WebView2.
- `macos.rs`: primitive. Child NSView plus WKWebView.
- `linux.rs`: primitive. GtkPlug plus WebKitGTK (creates its own GTK thread when needed).
- `unavailable.rs`: an explicit "no GUI" handle (when GTK/WebKit is missing the host sees an empty
  panel plus one log line).

## Why only two entry functions

The upper layer (`view.rs` / `editor::shutdown`) should only know "create a view" and "clean up
before unload". Platform differences (async COM, the GTK thread, the scheme handler) stay inside
the primitives.

## `create_for`

It returns `Result` rather than `Option`: failures such as "parent window unusable" or "host is
not on the UI thread" must be explainable in the log. The host only sees `K_RESULT_FALSE` and an
empty panel, so the log is the only clue.

## `EditorView`

Why this layer exists: the VST3 `IPlugView` and the CLAP `clap_plugin_gui` are two ABIs, but they
need exactly the same from a view: a parent window, a size, a focus and a close. Collapsing these
into one handle leaves the two shells differing only in translating the parent window handle to
`usize`, while WebView2 creation, page rebuild, the native file dialog, keyboard yielding and the
20 ms pump each have a single implementation.

Why not `Box<dyn EditorHost>`: the handle is created and used on the host UI thread, so `Rc` is
enough. Making it `Send` would force the three platforms to hide the real thread affinity (see
`port.rs`).

## `EditorView::host_tick`

In the floating form (GTK running on the plugin's own thread) the host never delivers a view
timer again; the next view callback the host makes is the only evidence that the host is alive.
VST3 `IPlugView::onSize`, `onFocus` and `setFrame` all call it. The CLAP equivalent entry is
`set_size` (CLAP has no focus callback). Without this beat, cleanup work on the private thread
would only happen on VST3.

## `EDITOR_MIN_SIZE`

Not 0: below this width the parameter editor and the timeline squash each other (the toolbar wraps
and the track header eats all horizontal space). A lower bound for the host is better than letting
it drag the window into a sliver that cannot be drawn.

## `clamp_editor_size`

One copy shared by both formats: size policy is a product decision, not ABI knowledge. Previously
VST3 `IPlugView::constrain` used 640..=16384 while CLAP `clap.gui.adjust_size` used
720..=4096 x 480..=2400, so the same user dragging the same window got different bounds in the two
shells.

## `shutdown`

It returns `bool` because `ExitDll` may only succeed when everything was really torn down. Leaving
a window class or thread that points into an unloaded code segment means the next window message
is a wild jump.
