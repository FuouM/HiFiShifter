# port.rs

Source: `backend/hifishifter-plugin/src/editor/gui/port.rs`

The port layer: two platform-independent traits and a capability self-report. It forms three
layers with the same shape as `editor::host_key_relay`:

| Layer | What it is | `cfg`? |
|---|---|---|
| Policy (`client.rs`) | Validation, routing, receipt pump, budgets, undo gate, event queue | none |
| Port (this file) | Two traits: who receives messages, who provides platform capabilities | none |
| Primitive (`windows.rs` / `macos.rs` / `linux.rs`) | Create the native view, inject scripts, forward JS callbacks to the Policy | per file |

## Why there is a batch of `dead_code` on Windows

The consumers of this file are the macOS and Linux primitives (custom scheme, navigation
allow-list, the `FloatingWindow` degradation). Windows uses the WebView2 virtual host and never
reaches them, but they must keep compiling, otherwise they would only rot until that platform is
built.

## Why the traits have no `hwnd` / `NSView` / `GtkWidget`

The handle types of the three platforms are unrelated, and the Policy only needs one opaque
integer: it is handed unchanged to the file dialog and the yield primitives, and each
implementation decides who understands it. An integer is used instead of a generic because
`ViewState` can only store `Box<dyn EditorHost>` (one concrete type); a generic would degrade it
into three `cfg` branches.

## `NativeWindow`

It is `usize` rather than a raw pointer because it is stored in `EditorClient` and passed to
`browser_files`, whose four platform services only accept an integer. A raw pointer would make
all those structs a source of `!Send` propagation although they never dereference it; the
dereference happens inside the platform implementation.

## `GuiFidelity`

Upper layers must not `cfg` everywhere: "can it embed" and "should the user be told" are platform
facts, not call-site preferences. The platform reports once, the Policy and `view.rs` read only
this enum, and adding a platform does not require revisiting decisions.

`FloatingWindow` is a degradation, not merely "another look": the pump is not on the host UI
thread, so `flush_dirty` and `host_undo.tick()` can only be made up on the host's next
`IPlugView` callback and the merge granularity of host Undo becomes coarser. The function works
but the semantics are lossy, so it must be visible (one log line).

## `EditorPort`

The input is an already serialized string. WebKit's structured `postMessage` goes through
`NSDictionary`/`JSCValue` conversion, where a `u64` id loses precision (`9007199254740993`
becomes `...992`) and receipts no longer match. A string is the only form that is byte-identical
on all three paths (WebView2 / WKWebView / WebKitGTK), so the Policy only produces strings and
the port only carries them.

The port does not queue by itself: queueing policy (limit, drop oldest, readiness gate) is a
decision and belongs to the Policy; the port only answers "can this one be sent now".

`show_error` is a port duty: how to make the user see an error is entirely platform-specific
(a child window on Windows, only the page on macOS/Linux), while when to report an error is the
Policy's.

## `EditorHost`

It does not require `Send`. VST3 guarantees that all `IPlugView` methods come from the thread
that called `attached` (`docs/thread-model.md`), so the handle belongs to that thread only. Adding
`Send` would only force the macOS and Linux implementations to hide an `Rc` (see the registry in
`linux.rs`) and buy no real guarantee. Places that need "post from any thread" (the GTK thread in
case 3) use a channel, not this handle.

`host_tick` is on the trait rather than in the Policy because it touches host APIs
(`flush_dirty` / `host_undo.tick()`) that must run on the host UI thread; in case 3 the Policy is
on another thread and cannot reach them.
