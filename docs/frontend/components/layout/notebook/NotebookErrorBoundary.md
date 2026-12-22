# NotebookErrorBoundary.tsx

Source: `frontend/src/components/layout/notebook/NotebookErrorBoundary.tsx`

Error boundary for the notebook.

## Why it is necessary

The app has no ErrorBoundary at all: an exception thrown during render or in an effect body **unmounts the entire React root**, the user sees a blank window and can only kill the process. The notebook is a heavy panel (editor kernel + image decoding + IPC); isolating it in a boundary means that in the worst case only this panel breaks, while the timeline and parameter editor remain usable.

The boundary also does two more things:

- reports the exception to the frontend error log (the same entry as the global fallback);
- provides a way out, "open in Markdown source mode" — when the rich-text view has a problem, the source view still lets people see and retrieve their notes.
