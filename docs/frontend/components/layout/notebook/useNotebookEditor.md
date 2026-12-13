# useNotebookEditor.ts

Source: `frontend/src/components/layout/notebook/useNotebookEditor.ts`

Mounting and syncing of the notebook editor kernel.

## Data flow (one-way, no duplicate state)

```
user input → TipTap transaction → serialise Markdown
           ├─ dispatch(setProjectNotesMarkdown)   // Redux updates at once (the save path reads it)
           └─ debounce → webApi.setProjectNotes   // backend records it as one undoable operation

external update (project load / app-level undo-redo) → only if different from "the value we last emitted"
replaceDocumentWithoutHistory(): one transaction with `preventUpdate` + `addToHistory:
false` replaces the whole document (see the function comment), so typing is not interrupted by
being written back by itself, and external updates do not get mixed into the editor's undo stack.
```

## Undo

Ctrl+Z inside the editor first goes through ProseMirror's own history (fine-grained, keeps the cursor position); only when the history is exhausted does it fall back to app-level undo (crossing a whole "edit notebook" step). So the semantics of the two stacks are an explicit "fine first, coarse after", rather than fighting each other.

## Connection with the backend history

The backend **structurally merges** consecutive notebook writes into one step (no matter how long the typing lasts). On switching mode, losing focus, closing the panel, or an editing pause longer than `historySplitIdleMs`, `seal_project_notes_history` is called so the next step starts a new one — an explicit signal that "this section ends here", instead of guessing.
