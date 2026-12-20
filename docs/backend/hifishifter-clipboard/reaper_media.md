# reaper_media.rs

Source: `backend/hifishifter-clipboard/src/reaper_media.rs`

Reads "REAPERMedia" from the system clipboard (the private format REAPER writes when copying
a media item).

## Why it lives in the shared clipboard crate

Same reason as `midi_clipboard`: the platform format names and platform branches can exist
only once. The standalone app's "paste REAPER item" reads through here, and the app side no
longer calls any platform clipboard API directly.

Platform format names:

- Windows: registered format `REAPERMedia`.
- macOS: NSPasteboard type `REAPERMedia`.
- Linux: REAPER uses `application/swell-REAPERMedia`; the old short name is the fallback.
