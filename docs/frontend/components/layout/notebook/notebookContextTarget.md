# notebookContextTarget.ts

Source: `frontend/src/components/layout/notebook/notebookContextTarget.ts`

Resolution of the right-click target and a snapshot of the menu switches (flags).

## Why it is separate from the menu contents

`notebookContextMenu.ts` is a pure function: given a target and a set of flags, it returns the array of menu items. But "what is the target" must be asked of ProseMirror (geometry + schema), and "what are the flags" must be asked of the editor state — both depend on a real editor, and putting them into the pure function would make it untestable.

So this file is the **only** layer that touches the editor instance: it translates editor state into two serialisable data structures and hands them to the pure function to decide what the menu looks like. Tests split into two sides: target resolution is tested with jsdom + a real editor (this file), and menu contents are tested with pure data (the builder file).

## The order must not be reversed

`applyContextSelection` is the **only** step that changes editor state (it moves the cursor to the target), and flags must be read after it — otherwise what is read is "the previous selection", and the menu would show mismatches such as "three paragraphs selected but shown as unselected". This ordering constraint is encoded in the single function `prepareNotebookContext`, so callers cannot get it wrong.
