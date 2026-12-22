# midi_clipboard.rs

Source: `backend/hifishifter-clipboard/src/midi_clipboard.rs`

Reads and writes the "Standard MIDI File" format on the system clipboard (the format REAPER
writes when copying a MIDI item).

## Why it lives in the shared clipboard crate

It is the same job as the crate's other formats: open the system clipboard, fetch a byte run
by a platform-private format name, and return a distinguishable error on failure. Both the
app and the ARA plugin read it (pasting MIDI in the plugin must behave like the standalone
app), so the format name and the platform branches can exist only once.

Platform format names:

- Windows: registered format `Standard MIDI File`.
- macOS: NSPasteboard type `Standard MIDI File`.
- Linux: REAPER uses `application/swell-Standard MIDI File`; the old short name is the
  fallback.

## `read_standard_midi_file` (macOS)

Why it takes `CLIPBOARD_LOCK`: the NSPasteboard write path in this process
(`write_contents` in `system_clipboard`: `clearContents` then `setData`) is not atomic. An
unlocked read can land after the clear and before the write, and report a normal write as
`midi_clipboard_empty`. Serializing requires holding the same lock as the crate's other
clipboard entry points; the Windows branch gets it through `clipboard_session`.

## `write_standard_midi_file` (Windows)

Why it replaces the whole clipboard instead of appending: the system clipboard has a
one-owner model, and Ctrl+C means "the clipboard now holds only mine". REAPER, FL Studio and
Studio One also clear and then publish this single format when copying MIDI, so the paste
side can be sure it received the segment that was just copied.

Why there is no text summary: other copies in this app attach readable text (for text
editors), but MIDI is binary, and pasting the word "MIDI" into a plain text box would only
make the user think the paste is broken. Only the MIDI format is published.

The whole open, empty, set sequence runs under the same process lock and backoff retry:
when an external program (clipboard manager, RDP, another DAW) briefly holds the clipboard,
the user should see "copy succeeded" rather than "clipboard is busy". This is the same
discipline as `system_clipboard::write_contents`.

## `write_standard_midi_file` (macOS)

Takes the same lock as the read path: `clearContents` plus `setData` is not atomic, and
without serialization a concurrent read lands in the "cleared but not yet written" window.

## `write_standard_midi_file` (Linux)

Publishes both the SWELL MIME name and the old short name. One target is not enough:
REAPER's Linux build asks for `application/swell-...`, while some tools ask for the short
name. A single `write_multi` puts both targets into one ownership session, so whoever asks
first gets the same bytes.
