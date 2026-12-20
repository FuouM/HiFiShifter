# share.rs

Source: `backend/src-tauri/src/platform/share.rs`

Output delivery facade: locate the files in the file manager, or announce where they are.

## Why locating output lives in the platform layer

On desktop delivery is `reveal_items_in_dir` (multi-select highlight). Mobile has no such
action: system file managers do not accept "highlight these files", and `revealItemInDir`
of `tauri-plugin-opener` is an empty implementation on mobile. Without separating them in
the facade, a mobile user clicking "show exported files" would get "success" with nothing
on screen, which is the silent failure this repository keeps forbidding.

Mobile delivery is "**announce the location**": the file is written to a system-visible
documents directory (see `super::paths::export_dir`) and the path is handed back to the UI,
which says "saved to the Files app".

## `reveal_or_announce`

Why in Rust rather than the frontend `@tauri-apps/plugin-opener`: `opener:default` only
grants `open-url` / `reveal-item-in-dir` / `default-urls` and **not `open_path`**, while the
Rust-side `OpenerExt` calls do not go through the ACL.

Why nonexistent items are filtered first: `reveal_items_in_dir` canonicalises internally,
so one missing path fails the whole reveal. When a stem export skips or fails one target
the others would be dragged down with it.

On mobile `announced` means "not highlighted in a file manager, the user was only told the
location"; the frontend picks its wording from it ("saved to ..." instead of "shown in the
file manager"). On desktop the behaviour is unchanged from before the refactor; when
multi-select reveal fails (some file managers do not support it) the folder of the first
file is opened as a fallback.
