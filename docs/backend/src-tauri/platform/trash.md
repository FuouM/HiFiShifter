# trash.rs

Source: `backend/src-tauri/src/platform/trash.rs`

Delete semantics facade: recycle bin versus permanent delete.

## Why a facade

On desktop, "delete the user's material" must go to the system trash: the material is not
in the app's undo stack and permanent deletion is irreversible. Mobile has **no
programmable trash**: the Android `MediaStore` trash covers only gallery/video, and iOS has
no trash API for third-party apps. Deletion on mobile can therefore only be permanent, and
the UI must say so **first** (a product semantics difference, not implementation laziness).

## `delete`

The caller must already have asked the user: this function does no second confirmation,
confirmation belongs to the UI and not to the facade. The desktop branch is byte for byte
what it was before the refactor: the `trash` crate handles the three platforms' trash
integration (Windows `IFileOperation`, macOS `NSFileManager`, Linux XDG trash).

## `is_recoverable`

The frontend picks its wording from it: desktop says "move to recycle bin", mobile says
"delete permanently".
