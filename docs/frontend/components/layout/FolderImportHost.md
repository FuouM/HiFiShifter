# FolderImportHost.tsx

Source: `frontend/src/components/layout/FolderImportHost.tsx`

Host of "import folder": listens for requests, scans, shows the dialog, performs the import.

## Why it is centralized in one globally mounted component

Three entry points (system drag-drop / file browser drag / context menu) may each start a folder import, and they sit at different places in the component tree. Putting the whole chain "scan → popup → dialog → import" here means entry points only emit one request event:

- there is only one dialog state, so there is no "two panels each pop one";
- the defaults, the timing of re-scans and the write point for remembered options each exist in only one place.

## Why folder import always shows a dialog (while multi-file import does not)

Multi-file import has only one question, "how to arrange"; three options fit in one sentence and a menu click is fastest. Folder import adds two **orthogonal** questions (whether to descend into subdirectories, whether to create track groups for folders), and the latter is only valid under "add across tracks" — not a shape a menu can express. The number of files does not change this shape: even with a single file, what the user dragged is **a folder**, and what they expect is "how does this folder come in".

## Why folders without media get a separate guard

When the user drops a directory containing no media files, a dialog is pointless (the import button would necessarily be disabled). Here we distinguish by entry source: explicit requests (context menu / right-button drag-in) still show the dialog, replacing silence with the explanation "no media files"; implicit drops simply return — otherwise an empty track would be silently created.
