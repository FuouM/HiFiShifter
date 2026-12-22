# notebookClipboardWrite.ts

Source: `frontend/src/components/layout/notebook/notebookClipboardWrite.ts`

Writes the notebook selection to the system clipboard (used by the context menu's "Cut / Copy").

## Why the editor's own copy event is not reused

Ctrl+C in the body goes through the browser's native copy: ProseMirror writes `text/html` and `text/plain`, then `installClipboardFlavorWriter` adds `text/markdown` and trims by settings. That path presupposes that **the editor holds focus and a native selection exists**.

The context menu does not satisfy this: clicking a menu button moves focus onto the button (in Chromium a button click focuses it), and `document.execCommand("copy")` then copies the "current document selection", which may already be empty at the moment of pressing on the menu item — showing up as "clicked copy, pasted nothing".

So here **neither focus nor the DOM selection is relied on**: the ProseMirror state is read directly (the selection lives in state and is unaffected by focus), and the three flavors are computed here and then written out. The semantics are exactly the same as `installClipboardFlavorWriter` — the same `computeClipboardFlavors` — so the "copy format" setting takes effect on both paths equally.

## Why `navigator.clipboard.write` is preferred

It is the only channel that can write several flavors at once (`writeText` can write only `text/plain`, and pasting into Word loses the formatting). This repo already has a precedent proving the path works under WebView2: `NotebookImageNodeView` writes PNG with `navigator.clipboard.write`. When it is unavailable, it falls back to `copyTextToClipboard` (the two-level fallback in `utils/copyText.ts`); the cost is plain text only — but "copy succeeded without formatting" is far better than "copy failed".
