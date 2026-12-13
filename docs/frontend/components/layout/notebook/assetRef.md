# assetRef.ts

Source: `frontend/src/components/layout/notebook/assetRef.ts`

Encoding and decoding of notebook attachment references.

In the Markdown body, attachments (images) are referenced with `hifi-asset://<id>[.<ext>][#w=<px>]`, and clipboard staging blocks are referenced with a ` ```hifi-clip ` fence. Both kinds of reference carry only an id; the bytes are **embedded in the project file** — see the description of the backend `notebook_assets` module.

This file does only pure string processing (no DOM, no TipTap), so it can be tested directly in vitest's node environment. The backend `notebook_assets::scan_asset_refs` is a Rust implementation of the same syntax; the two must stay consistent (export and cleanup both depend on it).

## Known difference from the backend scan

Scanning of `id:` lines: the frontend is **fence-aware** (it only takes them inside a `hifi-clip` fence), while the backend `referenced_asset_ids` takes them from every line. The backend being wider is the safe direction (at worst one more attachment is kept that could have been cleaned up), but the two should still converge on the same semantics in the future.
