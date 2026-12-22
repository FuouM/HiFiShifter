# notebookImage.ts

Source: `frontend/src/components/layout/notebook/nodes/notebookImage.ts`

The `image` node (notebook version).

On top of the official TipTap `image` it does three things:

1. **Width has only one source of truth.** In the document, `src` does not contain `#w=`; the width is the node's `width` attribute, and it is joined back into `src#w=<px>` only when serialising to Markdown (see `assetRef`). The official markdown serialisation does not know about width, so `serialize` is overridden here.
2. **Allows `data:` images** (`allowBase64`): the "embedded" storage mode and pasting from web pages both produce data URIs.
3. **Custom NodeView**: both `hifi-asset://` and local relative paths must fetch bytes through the backend and turn them into blob URLs; it also needs a "attachment missing" placeholder, alt-text editing, a context menu and drag-to-resize width.
