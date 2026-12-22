# vocalshifter.rs

Source: `backend/hifishifter-clipboard/src/vocalshifter.rs`

VocalShifter clipboard parsing, shared by the app and the plugin.

VocalShifter does not put data on the system clipboard. It writes the latest exchange as
files under `%TEMP%/vocalshifter_tmp`. The parser must preserve the existing behaviour
byte for byte: the format has no version number and no documentation, and the only
specification is the bytes VocalShifter itself writes.

## Why it lives in this crate

The app's command layer and the ARA plugin's command layer need the same parser. The plugin
used to have no access to this code, so "paste VocalShifter clipboard" in the plugin only
fell through to "Command unavailable". Moving the parser down into the format-neutral
clipboard crate lets both ends call one function, so there is no second implementation to
drift.

## Why failures are typed

"Never copied in VocalShifter yet" and "the copied content is broken" are two different
things to the user: the first needs a copy action, the second needs a re-copy. A single
`clipboard_not_found` would describe both with the same sentence.

## `MAX_CLIPBOARD_BYTES`

Why there is a cap: `.clb` is a file in a user-writable directory. Without a cap, a file
replaced by several GB would be read whole into memory on the command thread. A real
project's minute of data is only a few hundred KB, and 64 MiB is already two orders of
magnitude above any normal exchange file.

## `VsClipboardPoint`

Field order matches the offsets of a `.clb` record (see `parse_bytes`). All fields are kept,
not just the pitch: `volume`, `pan`, `formant_cents` and similar are inputs to parameter-line
paste, and dropping them would make pasting non-pitch parameters impossible.
