# notebook_assets.rs

Source: `backend/hifishifter-kernel/src/notebook_assets.rs`

Notebook attachment registry: images and HiFiShifter clipboard payloads.

## Bytes are embedded in the project file

The bytes of attachments (images, clipboard payloads) are stored as base64 directly in the
`notebook_assets` table of the project file, with no side directory:

- the project is self-contained: copy the `.hshp` alone, send it or put it in an archive and the
  images travel with it, so there is no "file is there but the image is gone";
- there is no side directory, no staging directory and no lifecycle of "copy the attachments on
  save as";
- scheduled backups carry the attachments naturally (the backup writes the project file itself).

The price is a bigger project file. The countermeasure is applied before writing: images are first
scaled to a long-edge limit, converted to WebP/JPEG, and de-duplicated by content hash (the same
image dropped repeatedly is stored once).

It is base64 and not msgpack-native bytes because the project file may be `.hshp` (MessagePack)
or `.json`, and in the latter `Vec<u8>` would serialize as an array of numbers (size explosion).
base64 is a compact string in both formats.

## Lifecycle

Attachments only grow, they are never deleted directly: deleting a reference (removing the image
from the body) merely makes the attachment "unreferenced" at save time, and the real cleanup
happens on save (`prune_unreferenced`). So when undo/redo restores a reference the attachment is
still there and no "image turns blank after undo" can happen. Hence within a session an attachment
is never hard-deleted.
