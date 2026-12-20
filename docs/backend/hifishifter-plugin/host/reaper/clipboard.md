# clipboard.rs

Source: `backend/hifishifter-plugin/src/host/reaper/clipboard.rs`

Host execution layer of the original GUI media clipboard. It stores real item state and curve slices
in **project time**, never host pointers.

## `ClipCurveSeed`

Why project time: curves only exist as `(root, param, project seconds)`. Copy takes "the run inside
this project window" along and paste does one linear remap, the same formula as `GeometryOp::Copy`.
The atlas's "source-domain curve + anchor" adds one more coordinate conversion, and that conversion
is exactly the one step that goes wrong under split / reverse / loop.

## `capture_curve_seed`

Why by **root track**: the authority is root-scoped, a child track's curves actually live on its
root. Reading by `clip.track_id` directly would read an empty table on a child track and make
"copy with curves" fail silently.

## `decode`

Why only a shape self-check: the clipboard comes from another process (even another machine's copy).
The content needs no "claiming", it is merely a run slice on project time; but the shape must be
trustworthy, otherwise one paste could pour a NaN window or an astronomically large sample count into
the authority.

## `available`

Why "unreadable" is not an error: this function answers "should the paste button light up", not
"report a host fault". It used to use `read_bytes()?`: an exclusive clipboard open plus 12 backoff
retries (about 800 ms worst case) plus a process-wide lock, and it propagated the failure as an error.
The frontend's availability polling thereby became a contention source: one project produced 16,738
`clipboard_open_failed` entries, each failure waiting out the whole retry budget. It now uses
[`hifishifter_clipboard::peek_bytes`] (read-only, no retry, no lock), and **any** read failure falls
back to `available:false`: no read means no data.

## `execute_paste`

Curves follow the clip: the source window is the project window at copy time and the target window is
the paste position; they are only a linear remap apart (`place_runs_from_window`). No geometry solving
happens here, because paste changes neither the source window nor the direction (both frozen in
`before`).

Why curves are not rolled back on failure: the pasted curves are written to disk **before** the item
is created. When the host fails to create the item, a curve the user never heard indeed appears in that
project window, but it sits at a position **without a clip**, which is the legal state fixed in round
three (a line can exist without a clip). Rolling back would need a "before paste" snapshot, while host
Undo can already remove the clip and the user can erase the line again. Using a subtraction that may
fail to rescue an addition that already failed only makes the failure path harder to reason about.

After the batch, the inventory must be collected again and the geometry cache and presentation
generation cleared, because native setters do not guarantee advancing the project change count inside
an Undo block; otherwise the media identity and geometry of the new clip wait for the next incidental
refresh.
