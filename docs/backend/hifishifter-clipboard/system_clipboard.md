# system_clipboard.rs

Source: `backend/hifishifter-clipboard/src/system_clipboard.rs`

Native system clipboard transport for HiFiShifter object data, shared by the app and the
plugin (formats and retry against system contention).

WebView clipboard APIs are permission-gated and unreliable on some platforms, so all
structured copy/paste data is written through this module.

Plain-text writes go through `write_text` on the same lock and retry path: WebView clipboard
APIs need transient user activation that has already expired by the time a Help-menu action
reaches the clipboard. See the Windows branch.

The binary payload is stored in a platform-native private clipboard format. The normal
`text/plain` slot is deliberately not used for the binary payload; it receives a short
human-readable summary such as "HiFiShifter: 3 clips copied". Pasting into a regular text
box therefore never produces base64 garbage.

For backwards compatibility, readers still understand the old
`HIFISHIFTER_CLIPBOARD_V1:<base64>` text envelope.

## Concurrency and contention

The Windows clipboard is a process-global, exclusive resource: `OpenClipboard` fails
(`ERROR_ACCESS_DENIED`) while any other window, in this process or another, holds it open.
Clipboard managers, RDP / Citrix sessions, screen readers, and apps doing delayed rendering
(Office, Explorer, WebView2) routinely hold it for tens to hundreds of milliseconds, which is
the kind of transient contention that used to make clip copy/cut fail at random.

Two defenses are implemented:

- `CLIPBOARD_LOCK` serializes every clipboard session inside this process (a second
  `OpenClipboard` from our own process would fail).
- `open_clipboard_with_retry` retries `OpenClipboard` with real sleeps (`clipboard-win`'s
  `new_attempts` only yields with `Sleep(0)`, which is effectively no wait at all), so
  momentary external holders almost never surface to the user.

Additionally `has_timeline_clipboard` is answered from a sequence-number keyed cache
(`clipboard_seq_num` / `CLIPBOARD_CACHE`), so the frontend's periodic availability poll stops
opening the OS clipboard at all unless its content actually changed.

## `base64::Engine` import

Its only user is `decode_text_envelope`. Mobile targets use the "Unsupported platform" stub
at the end of the file, where the envelope protocol has no user, so keeping the import
unconditional would add an unused-import warning on Android / iOS builds. Hence it follows
the same `cfg`.

## `MAX_CLIPBOARD_TEXT_BYTES`

Why the check lives in the shared layer: the app and the plugin both reject empty text and
abnormally large payloads. Two copies of the check would diverge sooner or later, and the
`error` code the frontend receives would change with the host. The validation does not touch
the OS clipboard, so unit tests can assert it directly.

## `CLIPBOARD_LOCK`

`pub(crate)` so the macOS reader in `midi_clipboard` takes the same lock; a separate lock
would not serialize against this module's write path. Mobile has no lock because it
serializes "open the system clipboard exclusively", which only the three desktop platforms
implement. The mobile write path returns `clipboard_unsupported_platform` directly (see the
end of the file), so there is nothing to serialize.

## Backoff helpers

`clipboard-win::Clipboard::new_attempts` retries with `Sleep(0)`: it yields the scheduler but
waits virtually no time, so genuine contention (a clipboard manager, RDP, WebView2, another
app's delayed rendering) fails all attempts instantly. We retry with growing real sleeps
instead; the worst case is about 800 ms before reporting failure.

Whole write sessions (open, empty, set) are retried as one atomic unit: a failure
mid-session leaves the clipboard already emptied, so only a full re-run guarantees a complete
write.

## `ClipboardBitmap`

A bitmap on the system clipboard; `bytes` is the raw DIB (including `BITMAPINFOHEADER`). It
is deliberately not encoded to PNG here: the backend has no image-encoding dependency, while
the frontend has the browser decoder (`createImageBitmap`) and a canvas (scale, convert to
WebP). Wrapping a BMP file header is a small job left to the frontend; the backend only reads
the raw bytes.

`read_bitmap_dib` is not implemented on non-Windows platforms: macOS / Linux screenshot tools
usually also put an image file (TIFF/PNG) on the clipboard, and the WebView `paste` event can
already obtain the `File`, so no fallback is needed.

## `read_bitmap_dib` (Windows)

Returns the raw DIB (`BITMAPINFOHEADER` + palette/masks + pixels), not a displayable image
file. The frontend prefixes a 14-byte BMP file header and hands it to the browser's image
decoder, so the backend needs no image encoding library.

Why it exists: when an image file is copied from Explorer, the WebView `paste` event carries
a `File`. Screenshot tools (Win+Shift+S) only put a bitmap on the clipboard, and the event may
then carry nothing, so this process must read `CF_DIB` directly. `CF_DIB` is a predefined
format (id 8) and is accessed by id.

## `write_text` (Windows)

Writes plain text to the system clipboard (`CF_UNICODETEXT`), replacing the whole logical
clipboard.

Why a native plain-text channel is necessary: "copy path" and the copy-link action in About
used to go only through the WebView's `navigator.clipboard`. That needs transient user
activation and clipboard permission, but the call site comes after a dynamic import and
several IPCs, so the gesture has long expired, and WebView2's custom protocol often refuses
the permission outright. The copy therefore always failed, while the UI guessed the cause as
"clipboard busy, please retry" (a retry never helps).

The native channel needs no user gesture. It reuses `CLIPBOARD_LOCK` and the real backoff of
`open_clipboard_with_retry`, so when an external program briefly holds the clipboard the copy
succeeds automatically after at most about 800 ms. The whole open, empty, set sequence is
retried as one atomic session, avoiding an empty clipboard after a mid-way failure.

`set_string` includes `EmptyClipboard` (`DoClear`), which clears the private object format as
well, so the availability cache must be invalidated after a successful write.

## `peek_bytes` (Windows)

A read-only probe with no retry and without the process lock: is there HiFiShifter data now.

Why it must be a separate path rather than reusing `read_bytes`: `read_bytes` is designed for
"the user really wants to paste": exclusive open, 12 backoff retries (worst case about
800 ms), and holding `CLIPBOARD_LOCK` throughout. The availability probe (the frontend
periodically asking whether the paste button should light up) only needs yes/no. Probing with
`read_bytes` would make the probe itself a source of contention: it fights WebView2 and the
host repeatedly for the exclusive clipboard and waits the full 800 ms each time it loses.
Measured, this produced 16,738 `clipboard_open_failed` log lines in one project and yielded
the clipboard to the opposing side.

This function does a single `open()` (no owner, so it does not take over the clipboard) and
gives up immediately on failure; no retry, no lock. Every failure returns `None`: for the
question "is there data", unreadable means none, not an error.

Details inside: the legacy writer only used the text envelope (`HIFISHIFTER_CLIPBOARD_V1:`).
`CF_UNICODETEXT` is a predefined format (id 13) read directly by id, with no registration.
Text is UTF-16LE with the NUL terminator removed.

## `peek_bytes` (non-Windows)

Without the "exclusive open" contention model, a plain read is enough.

## `MAX_CLIPBOARD_BYTES`

Upper bound of bytes for one per-format clipboard read (256 MiB, about 8K x 8K x 32 bpp;
normal screenshots are far smaller).

Why it exists: the size reported by `raw::size` is decided by the clipboard owner, and any
process running as the same user (clipboard manager, RDP session, another app) can put an
arbitrarily large block of global memory on the clipboard. Each reader used to do
`vec![0u8; size]` directly, and a 4 GiB block was enough to push the host process into an
allocation failure (an abort on Windows, a DAW crash in the plugin). The size is now checked
before reading, and over the limit counts as "that format is absent"; paste has other sources
anyway (File / plain text). This crate's own data (object format, MIDI file) and user
screenshots are all far below the limit. Readers over the limit fall back to the text
envelope path.

## Linux session detection

The Wayland/X11 decision uses `linux_clipboard::is_wayland_session` everywhere. A copy of it
used to live here, with plain-text write and object read each deciding separately, which
would diverge sooner or later.

## `write_text` (Linux)

Uses the same X11/Wayland ownership session as `write_bytes`, but publishes only plain-text
targets.

Why Wayland publishes a single target: `write_wayland_multi` maps both `text/plain` and
`UTF8_STRING` to `MimeType::Text`, and two sources with the same MIME make `copy_multi` fail
outright. X11 has no such limit, so both targets are published there, to satisfy old apps'
`UTF8_STRING` requests.

## `write_bytes` (Linux)

REAPERMedia is co-written in the same clipboard ownership session. Both the SWELL MIME name
REAPER uses on Linux and the legacy short target are advertised, so old and new readers can
paste the data.
