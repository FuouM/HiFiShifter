# FolderImportDialog.tsx

Source: `frontend/src/components/layout/FolderImportDialog.tsx`

"Import folder" options dialog.

## Why folder import needs a dialog and multi-file import does not

Multi-file import has only one question, "how to arrange"; three options fit in one sentence and a menu click is fastest. Folder import adds two **orthogonal** questions: whether to descend into subdirectories (decides "what the set of files to import is") and whether to create track groups for folders (decides "whether placement mirrors the directory structure"). The latter is only valid under "add across tracks". This is not a shape a menu can express, and REAPER also pops a dialog for this — users expect to "be asked once".

## Why the two options hide differently under conditions

Recursion is "no choice this time" (there are no subdirectories), so it is simply not shown; creating track groups is "can't be adjusted in this mode", so it is shown but disabled — letting the user see it, and see why. In ARA plugin mode it has an additional reason, "this feature itself is not in the plugin" (see `canCreateHostTrackGroups`).
