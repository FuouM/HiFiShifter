# protocol.rs

Source: `backend/hifishifter-plugin/src/editor/gui/protocol.rs`

The pure-function contract between the page and native code: message shape, length, asset paths,
MIME types and the navigation allow-list.

## Why a separate file

These checks must be unit-testable, but their call sites all live in functions that need COM, an
`NSView` or GTK; once inlined they could only be verified by running the host. This file uses no
platform types and no `unsafe`: the three platforms share one set of checks.

## Why the bridge and the shape live together

The bridge script (`bridge.js`, plan `4.2`) and the validation here are the two ends of one
contract: the script sends the string unchanged to native code, and this file accepts only one
shape. Changing one end requires changing the other, and keeping them in one directory lets the
same review see both.

## Why `dead_code` is allowed on Windows

The consumers of this file are the macOS and Linux primitives (custom scheme plus navigation
allow-list). Windows uses WebView2 virtual host mapping and never reaches them, but the checks
must keep compiling, otherwise they would rot until that platform is built.

## `MAX_MESSAGE_BYTES`

1 MiB, the same number as the current Windows value (`1024*1024` in `webview.rs`). It protects not
memory but "the host UI thread is not held up by one message": parsing 1 MiB of JSON is already in
the millisecond range, and anything larger should go through the file channel (importing audio and
exporting a diagnostics package do this).

## `MAX_ID`

A JS `Number` is exact only up to 2^53-1. An id above that has already lost precision after
`JSON.stringify`, so the receipt never matches and the request hangs until timeout. Rejecting is
better than silently hanging for 30 seconds.

## `SCHEME` / `ORIGIN` / `PAGE_URL`

Why not `file://`: three hard reasons. Cross-origin loading of ES modules needs a non-public
preference; the origin of `file://` is opaque and `localStorage` throws (the synchronous read in
`uiStorage` would blow up); and `'self'` in the CSP is ambiguous under `file://`. See plan `5.3`.

## `PAGE_READY`

The only new message of the frontend: the first one after the page script has installed its
listener. It needs no receipt and produces no state; it only turns a "blank page" into a
searchable log line (`[gui] page ready after 143ms`). Routing it through the command table would
require an id for it, and then the frontend would have to keep a promise that never resolves.

## `PAGE_HEAP`

Periodic memory self-report (every 15 s). Like `PAGE_READY` it is a diagnostic reading: no
receipt, no state, it only hands over `performance.memory`. The command table would need an id and
a never-resolving promise in the frontend for something that happens once every 15 s.

## `parse_request`

It returns `Option` rather than `Result` because the callers (the callbacks of the three
platforms) treat "invalid" identically: drop it and do nothing. An error type would only make
every platform write its own log line.

## `mime_for`

The table is hand-written instead of using `mime_guess`: there are only a handful of extensions
and one wrong entry means a blank page. `.js` served as `text/plain` is rejected by module
loading, and a wrong type for `.wasm` makes instantiation fail. Writing it by hand makes the
supported types visible in the code and lets the check be unit-tested.

## `resolve_asset`

Three checks, all required:

1. Reject absolute paths and `..` segments: the request path comes from the page, and the page can
   be rewritten by injected script.
2. Compare prefixes after `canonicalize`; otherwise a sibling directory such as `frontend-evil/`
   gets through the prefix match.
3. It must be a file: a directory makes `fs::read` fail, but the error message would leak the
   directory contents.

Empty segments (`a//b`), `.` and `..` are always rejected: the page has no reason to use them and
relaxing any one of them adds a special case.

## `js_expression`

Why not plain concatenation: receipts carry user data (clip names, paths, error text). Splicing
it into `window.__hfsDeliver(<json>)` runs into two traps. JSON is only an approximate subset of
JS object-literal syntax (`__proto__` and U+2028/2029 can change semantics), whereas wrapping it
in a string and calling `JSON.parse` has exactly one interpretation.

U+2028 and U+2029 are escaped too: before ES2019 they terminate string literals. Escaping them
costs nothing and removes a whole class of "blank page on some old WebKit".

## `is_allowed_navigation`

A prefix check rather than equality: `plugin.html` may be followed by a query string or a `#`
fragment. The real security boundary is scheme plus host (`hfs-plugin://local/`), not the path.
