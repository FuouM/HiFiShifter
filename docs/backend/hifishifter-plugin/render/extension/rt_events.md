# rt_events.rs

Source: `backend/hifishifter-plugin/src/render/extension/rt_events.rs`

Pass-boundary diagnostics that used to be `format!` + `log::` calls on the audio thread. The audio
thread stores a plain record into a fixed ring of atomics; the session actor heartbeat
(`ExtensionOwner::flush_realtime_logs`) formats and logs it. It generalises the single `run end`
slot of `ProcessingPass::end_run` + `take_pending_end_log`.

## What moved

| Line | Queued from | Level |
| --- | --- | --- |
| `[capture] feed begin kind=pinned ...` | `note_stream_geometry_probed` | info |
| `[capture] feed end ... reason=transport` | `note_stream_geometry_probed` | info |
| `[capture] feed end ... reason=reset` | `reset_transport_session` | info |
| `[capture] tape alignment: ...` | `feed_anchor`, `log_alignment_state` | info |
| `[capture] tape alignment contradiction: ...` | `feed_anchor` | info |
| `[capture] anchor confirm: ...` | `feed_anchor` | info |
| `[capture] pass begin ... kind=offline` | `ProcessingPass::note_offline_block` | debug |
| `[capture] pass begin ... kind=frozen` | `ProcessingPass::note_preview_block` | debug |
| `[capture] render run N reached M passes ...` | `ProcessingPass::begin` | warn |
| `[capture] no project mapping for this block ...` | `capture_stage` | debug / warn |

Except for the alignment lines, which replaced the former `anchor probe` line, text and level are
unchanged, and so is the `log` target of the original call site. Values that
only the formatter needs (mapping mode, anchor policy) are read at drain time; they are process-wide
switches.

## Drop policy

The ring holds 32 records. When the reader is stalled and the ring is full the NEWEST record is
dropped and counted; the next drain adds one `[capture] realtime diagnostics ring was full; N
event(s) dropped` warning. Nothing allocates or overwrites unread evidence.

The no-mapping note fires per block while a block has no project position, and its log line is rate
limited to one per 10 s anyway, so it uses a latest-wins atomic slot instead of ring entries and
still goes through `log_limiter::emit_limited_key` on the heartbeat (the "suppressed" count is
therefore per heartbeat, not per block).

## Not on this path

`await_offline_first_block` (`lifecycle.rs`) logs and sleeps, but only for an explicit offline
render thread (it returns early on any host thread). It is not a realtime path.
