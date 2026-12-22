# notebookClipboard.ts

Source: `frontend/src/components/layout/notebook/notebookClipboard.ts`

Two-way transfer between the notebook and the system clipboard.

Three jobs:

1. **Copy** (writes multiple flavors): `text/html` for Word / web pages, `text/plain` holding the Markdown source (pasting back into a Markdown editor / chat window loses no structure), and additionally a `text/markdown` (a few applications recognise it). ProseMirror writes html and plain by itself; here only the Markdown one is added, and flavors that are not wanted are trimmed according to settings.
2. **Paste** (reads in and routes): image file → insert image; HiFiShifter payload → staging block; HTML → sanitised and converted to Markdown; plain text → whether to parse it as Markdown is decided by settings.
3. **Conversion between staging blocks and the system clipboard**: take the payload bytes out and store them in the project attachments, or write the staged bytes back to the clipboard unchanged, then reuse the existing paste chain to insert them into the timeline.
