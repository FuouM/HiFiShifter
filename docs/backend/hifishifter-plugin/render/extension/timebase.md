# timebase.rs

Source: `backend/hifishifter-plugin/src/render/extension/timebase.rs`

Diagnostic encoding of the host timebase. The real domain detection moved to
`host_clock.rs` (HostClock). Only a stable code remains here, used by logs, the block
ledger and frontend readings. Code values are append-only: a number that has appeared in a
log must keep its meaning.

## Why the old classifier is gone

`classify_domain_switch` expressed a "domain switch" as a heuristic: within 2 seconds, on
the order of 5 seconds, except for a rising edge of kPlaying. The VEGAS Event FX switch
happens exactly on the kPlaying rising edge, so it was skipped permanently. Keeping a
classifier proven to miss cases would only lead the next reader to believe it still works.
