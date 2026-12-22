# midi_event_table.rs

Source: `backend/hifishifter-kernel/src/midi_event_table.rs`

Codec and read-only projections of REAPER's native MIDI event table.

## Why this layer exists

What the host hands us is not a "note list" but a raw event table: every event consists of
`delta(4) + flags(1) + len(4) + message`. The old implementation translated only part of it
into notes / controllers and rebuilt a table on write-back, so mute bits, SysEx, Meta and
unknown state were silently dropped. The user saw "I only muted a note and it disappeared".

This module makes the host event table the single content representation:

- Decoding keeps tick / flags / the raw message.
- Encoding re-sorts in stable order but never rewrites message bytes.
- An empty table is a legal value, not an error.
- State that cannot be given semantics goes into `Raw` and can still be written back losslessly.

Semantic projections (note pairing, controller translation) are read-only and take no part in
write-back; write-back always goes through the raw event table. This division of labor is the
structural guarantee of "no data is lost", not the discipline of call sites.
