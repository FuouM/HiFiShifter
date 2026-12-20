# outbound.rs

Source: `backend/hifishifter-plugin/src/editor/gui/outbound.rs`

The outbound bridge classifies messages bound for the page, coalesces them, and takes batches
within a byte budget.

## Why it exists

`tick()` runs every 20 ms on the host UI thread and, at its end, calls `post_message` for each
receipt and event to WebView2. A real REAPER session read:

```text
02:08:22.445  [gui] outbound big message bytes=1915519
02:08:53.139  [gui] outbound bytes=64526480 over 60.0s (1075133 B/s)
```

The idle baseline on the same machine is 19 400 B/s, so this was 55 times higher.
`PostWebMessageAsJson` is a synchronous call: while the browser process parses 1.9 MB of JSON,
runs React and draws canvas, the call blocks the poster, which is the host UI thread. Once the
host thread is stuck there it stops pumping messages, and the WebView2 delivery relies on that
pump, so "we wait for the page" and "the page waits for us" can lock each other.

## Why not start a sender thread

`EditorPort` is `Rc<dyn EditorPort>`: the view handles of all three platforms belong only to the
host UI thread (see `port.rs`). Making it `Send` would force the macOS and Linux implementations
to hide the `Rc` and buy no real guarantee. So this layer addresses volume, not threading: the
same bytes are not sent twice, state messages keep only the newest, and every tick has a hard
budget.

## The three message kinds

| Kind | Criterion | May be dropped | Why |
|---|---|---|---|
| `Reply` | has an `id` | never | A lost reply leaves the frontend promise hanging until its 30 s timeout and holds in-flight budget |
| `State` | `event` is `plugin_apply_state` / `plugin_host_changed` | coalesced to the newest | They are "refetch once" hints; an older one only makes the frontend refetch once more |
| `Bulk` | everything else | kept within budget, oldest dropped when over | They are pure notifications (import progress, diagnostic readings); old ones have no value |

## `OUTBOUND_BATCH_BYTES`

Per tick at most 256 KB: 20 ms per tick gives a worst case of 13 MB/s, measured far lower. 256 KB
is also the order of magnitude a single message should not exceed (`BIG_MESSAGE_BYTES` is 1 MiB,
and that reading exists precisely for messages like the 1.9 MB one). Limiting a tick to this
order bounds the blocking time of each `post_message` on the host thread.

`OUTBOUND_BATCH_REPLIES` (32) has the same value as the original `take(32)` in `pump`.

## `OutboundKind` classification

`plugin_apply_state` and `plugin_host_changed` count as `State`: they are "the timeline or state
changed, fetch once" hints. The frontend refetches the whole thing, so sending N of them gives
exactly the same result as sending 1.

## `coalesce_events`

It does not sort: event order is arrival order. Coalescing only removes superseded events and
does not change the relative order of the ones that remain.

Replies are always kept: a lost reply hangs the frontend promise until its 30 s timeout and keeps
occupying the in-flight budget (once all 32 are used the view rejects every later command).
Therefore replies take no part in any budget.
