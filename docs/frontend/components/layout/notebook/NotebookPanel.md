# NotebookPanel.tsx

Source: `frontend/src/components/layout/notebook/NotebookPanel.tsx`

The notebook panel.

Three views (rich text / Markdown source / split) + formatting toolbar + find + attachment management + export, plus image drag-and-drop / paste and clipboard staging blocks.

## Difference from the old version

The old version was "textarea editing + read-only preview"; now it is a **rich-text editor with Markdown as the single source of truth**: opening it shows an interactively editable rich-text view by default, and the source view retreats to "expert mode".

## State boundaries

- The body exists only in `session.project.notesMarkdown` (the same-named field as the backend, saved with the project);
- View mode and settings are in this panel's `notebook` slice;
- The attachment index stores only summaries (id / size / metadata); the bytes always stay on the backend's disk.
