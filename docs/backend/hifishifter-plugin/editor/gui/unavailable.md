# unavailable.rs

Source: `backend/hifishifter-plugin/src/editor/gui/unavailable.rs`

The single implementation of the "no GUI" path.

## Why it is not an error branch

Missing GTK or WebKit is an expected environmental fact (the host lacks the dependencies, there
is no display server, or a Wayland session offers no embeddable surface). The upper layer wants
"the host shows an empty panel and the log has one searchable reason", not an `attached` that
throws a string nobody reads.

## Why a real handle

After a successful `attached`, `view.rs` calls the handle on `onSize` and `focus`. Returning
`None` would add a null-check branch at each of those places, while all they need is "do nothing".
