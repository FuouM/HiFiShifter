# linux_clipboard.rs

Source: `backend/hifishifter-clipboard/src/linux_clipboard.rs`

Linux multi-format system clipboard transport (X11 and Wayland).

`xclip` / `wl-copy` can only offer a single payload per selection, which is not enough for
the native HiFiShifter copy operation: it must publish both
`application/x-hifishifter-object` and REAPERMedia (plus a readable text summary) in the same
clipboard ownership session.

- X11: one long-lived XCB clipboard owner window advertises every target and serves selection
  requests itself (including INCR for large payloads).
- Wayland: `wl-clipboard-rs` offers multiple independent MIME sources.

## `IncrTransfer::data`

A snapshot of the data taken when the transfer starts. INCR declares the total byte count in
the handshake. Every later clipboard write replaces `entries`, so re-reading the current
entries chunk by chunk would change the data mid-transfer and mismatch the declared size
(a corrupted protocol). The snapshot lets an in-flight transfer finish steadily, and new
content is served by new requests.

## `X11_OWNER`

When the service thread exits (the X connection dropped) it clears the slot, and the next
`x11_owner()` rebuilds the context and thread. Otherwise the `OnceLock` would keep the remains
of a dead thread, and every later clipboard write would silently have nobody serving it.

Why the slot holds an `Arc`: the service thread also holds a reference to this slot (see
`x11_serve`), so callers must get a handle that shares the same context with the slot. A bare
value could only be cloned into independent owners, and the writer and the service thread
would not see the same object.

## `x11_owner`

Why the lock is held during the whole initialization: a concurrent second caller waits instead
of building its own set. In the old implementation, when two threads initialized at the same
time, the loser left behind a service thread that never exits and an X connection nobody
reaps, a one-off leak.

## `x11_serve`

Why transfers are keyed by `(requestor, property)`: keyed by the property atom alone, two
pasters using the same property name (for example both `XCLIP_OUT`) overwrite each other, the
later one evicts the earlier transfer, and chunks get written to the wrong window.

New content no longer clears in-flight transfers: each transfer holds the data snapshot from
its start (see `IncrTransfer::data`), and finishing what it declared is the protocol-correct
behaviour. The old implementation called `clear()` as soon as a refresh arrived, cutting off
transfers being read, so the requestor hung until timeout.

Event handling uses the xcb 1.x enum `xcb::Event::X(x::Event::...)`, not
`response_type()` plus `cast_event`.

Why an error breaks instead of continuing: after the connection drops, `wait_for_event`
returns `Err` immediately every time, so `continue` would be a 100% CPU spin without any
sleep. The service thread exits and clears the owner slot, and the next clipboard operation
rebuilds the whole context.

INCR: the requestor deletes the property after each chunk, and we answer with the next chunk
on `PropertyNotify(PROPERTY_DELETE)`. `STRUCTURE_NOTIFY` also delivers the window's
`DestroyNotify`: when a requestor crashes or its window is destroyed midway, no more
`PropertyNotify` arrives, and an in-flight entry (holding an `Arc` of the whole data snapshot)
would leak forever in a long-lived host process without this eviction.

On `DestroyNotify` (including a crash) the requestor's INCR transfer will never see its next
`PropertyNotify`, so all of its entries are evicted by requestor, so the whole data snapshot
does not linger in a long-lived process.

## `intern_atom`

Since xcb 1.x there is no free function like `intern_atom()`: send an `x::InternAtom` request
to get a cookie, then `wait_for_reply`.
