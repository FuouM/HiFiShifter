# macos.rs

Source: `backend/hifishifter-plugin/src/editor/gui/macos.rs`

macOS primitives for the plugin editor: a child `NSView` that hosts a `WKWebView`.

## Why add a child view instead of opening a window

The host hands over its own `NSView*` (`kPlatformTypeNSView`; coordinates are logical points).
We put a container view inside it and the `WKWebView` inside the container, so the host's
layout, scaling, hiding and tab order keep working and we never manage a window lifecycle.

## Why no run loop of our own

`NSApplication` is already running. The receipt pump hangs on an `NSTimer` (20 ms, the same
rate as the Windows `WM_TIMER`) added to `NSRunLoopCommonModes`. The default mode stops during
drags and menu tracking, which would stall receipts while the user drags a clip.

## Why `hfs-plugin://` instead of `file://`

Three hard reasons: cross-origin loading of ES modules needs a non-public preference; the
origin of `file://` is opaque so `localStorage` throws; and `'self'` in the CSP is ambiguous
under `file://`. See plan section `5.3`.

## The four small ObjC classes

Each class holds one `Rc<RefCell<EditorClient>>`. Callbacks must find the policy state, and
the policy is a plain `!Send` Rust struct. VST3 guarantees that `IPlugView` and WebKit's
main-thread callbacks run on the same thread, so `Rc` is safe here; `MainThreadOnly` pins that
at the type level (these objects can only be created and used on the main thread).

`HFSSchemeHandler` is also `MainThreadOnly`: WebKit calls `WKURLSchemeHandler` on the main
thread and the `alloc(marker)` construction only exists for `MainThreadOnly` classes. This keeps
construction and calls under one constraint set and needs no `unsafe impl Send`.

The script handler does nothing but forward to the policy, the same discipline as the Windows
`WebMessageReceived`: a UI callback must not analyse, infer, read files or wait on a worker.

## `HFSContainerView`

It must be a subclass because drag and drop needs `NSDraggingDestination`, which is a protocol
on `NSView`; a plain `NSView` does not respond to it. The container is the only view in this
module with behaviour: it draws nothing and only translates dropped files into `native_drop`
events.

It only reads the string form of `public.file-url`. Multiple files would need
`readObjectsForClasses:options:` (an `NSArray<AnyClass>` plus a downcast of `NSArray`), and there
is no macOS locally to verify that type juggling. `public.file-url` is present for every file
dragged from Finder, and taking the first path makes "drag one wav in" work. If nothing can be
read it returns `false`, which is no worse than having no drag and drop at all.

In `performDragOperation:` the body is wrapped in an immediately invoked closure because
`define_class!` inlines the method body into an `extern "C-unwind" fn ... -> Bool` imp function.
A `return` in the body would return from that function, so `return false` would have to be a
`Bool`. The closure keeps `return` in its own scope and leaves the body as one `bool` expression.

## `serve_asset`

An explicit body for a missing asset, instead of failing silently: a package missing one asset
is the most common packaging mistake, and an empty response would look like "the page shows
nothing".

Header values are bound to locals before `&*` because `NSMutableDictionary::insert` takes a
generic `&CopiedKey` key and deref coercion only works on concrete types. Writing
`&NSString::from_str(..)` directly gives `&Retained<NSString>`, and `Retained` is neither
`NSCopying` nor `CopyingHelper`, which produces two unrelated-looking trait errors.

The status code is cast explicitly: `statusCode:` is `NSInteger` (isize) and the computed value
is `i32`; without the cast it is a type error, not an implicit promotion.

## `MacHost::attach`

Resize uses logical points: `iplugview.h` states that coordinates are logical units on macOS and
physical pixels on Windows and Linux, so the size must not be multiplied by `backingScaleFactor`.

The website data store is non-persistent. Plugin window user data is temporary per process (like
the per-process profile directory on Windows): preferences persist through the backend config
file, and the WebView must not write into the host's container directory.

The timer is added to `NSRunLoopCommonModes` because the default mode stops during drags and menu
tracking, when receipts would stall while the user holds the mouse button dragging a clip.

## `close_view`

Order matters: remove the `messageHandler` before tearing down the view. `addScriptMessageHandler`
is a strong reference, so skipping it leaks a webview every time a window opens (the retain-cycle
warning in plan section `5.4`).

It uses `view.webview` rather than the port's: `MacPort::close()` sets the port's webview to
`None`. Closing first and removing the handler after made the `if let Some` always miss, so the
three handler-removal steps were dead code and every open/close leaked a whole `WKWebView`
(review round 5, P1-4). The `Retained` owned by `View` is unaffected by the port closing.
