# systemClipboard.ts

Source: `frontend/src/utils/systemClipboard.ts`

Utilities for reading and writing objects on the system clipboard.

The actual transport is done by the Rust backend: it writes the platform's native custom format, with a base64 text envelope attached as a fallback. This way copy-paste between two HiFiShifter processes does not depend on the WebView's clipboard permission, and works on Windows / macOS / Linux.

Single-clipboard discipline: timeline Clip and parameter-line payloads share the same native-format slot and overwrite each other (the last copy wins); the reader parses by its own format, and a parse failure is treated as "no pasteable data of this kind" (the timeline side uniformly reports timeline_clipboard_empty, which the frontend maps to the hint "nothing pasteable in the clipboard").

The parameter-line payload is currently version v2 (`segments` + relative offsets, see pianoRoll/paramClipboardMapping). v1 (a single-segment `values`) can still be read in, so data written into the slot by an older-version process does not make pasting fail.
