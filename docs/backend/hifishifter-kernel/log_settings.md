# log_settings.rs

Source: `backend/hifishifter-kernel/src/log_settings.rs`

Read/write of `log_settings.json`: a light log-policy file separate from `UiSettings`.

## Why it is not part of app_config.json

Logging is initialized at `main.rs:40` / the DLL entry, while `UiSettings` only arrives with the
Tauri setup (`lib.rs:472`) and the frontend's `get_ui_settings`. Putting the explicit choice
"no logs" inside a huge config file would make every launch write some log first. A separate
file also keeps the full serialization of the 70+ fields in `persistUiSettings` from writing
the level back to the default.

## Format

`schemaVersion=1`; unknown fields are ignored:

```json
{"schemaVersion":1,"verbosity":"low","updatedAt":"...","updatedBy":"ui",
 "temporaryUntil":null,"lastSessionId":null}
```

Invalid values, parse failures and future versions all fall back to `Low`, and one line is
written to stderr as self-proof (the last channel when the logging system itself fails; it is
not regular logging).

## `save_to`

The error carries the path. On mobile the real cause of "changing the level fails" was that the
config directory did not resolve (it fell back to an unwritable temp directory). With only
"create config dir failed: Permission denied", neither the user nor we can tell where it tried
to write; with the path, one log line locates it.
