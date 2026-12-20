# clipboard.rs

Source: `backend/src-tauri/src/commands/clipboard.rs`

System clipboard commands: plain-text write plus reading/writing the HiFiShifter private
object format. Both share the process lock and contention back-off of `hifishifter-clipboard`.

## `write_clipboard_text`

`write_system_clipboard_object` writes the private object format plus a one-line English
summary, replacing the user's clipboard with an application-internal payload. "Copy path" and
"copy repository link" need plain text that can be pasted straight into an issue. The two share
the lock and back-off but have different format semantics.

## `write_clipboard_text` (native channel)

`navigator.clipboard.writeText` needs transient user activation and clipboard permission. Menu
actions run after a dynamic import and several IPC calls, so the gesture has long expired, and
Tauri's custom protocol does not guarantee the permission. The native channel needs no gesture,
and brief exclusive holds by other processes are absorbed by the shared layer's back-off.
