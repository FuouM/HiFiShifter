# midi_clipboard.rs

Source: `backend/hifishifter-kernel/src/midi_clipboard.rs`

Selection ↔ system clipboard SMF round trip. It does two pure things: encode a selection as
Standard MIDI File bytes, and parse bytes back into `MidiTakeData`. Reading and writing the
clipboard is done by `hifishifter_clipboard`; the command layer only carries the bytes.

## Why time is zeroed

The paste anchor is decided by the user. If the original absolute time were carried into the
SMF, pasting into another project or clip would land far in the future. Copying a selection
must be relative to its start.
