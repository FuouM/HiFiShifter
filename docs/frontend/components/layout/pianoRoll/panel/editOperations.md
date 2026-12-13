# editOperations.ts

Source: `frontend/src/components/layout/pianoRoll/panel/editOperations.ts`

The parameter editor's command execution body: the thousand-line `switch` of `handleEditOp`.

## Why a separate file

It is the largest block of **pure execution** logic in the panel: an op comes in, it works out which frames to write and which orchestration to follow (selection transform / clipboard / vibrato / conversion), then hands the result to the backend. It looks at no JSX and arranges no layout, and has nothing to do with "how the panel is laid out" — yet it was crammed into the same hook as view, scrolling and drawing, and reaching it meant scrolling through seven thousand lines.

## How dependencies are obtained

The 33 captured values (store snapshot, refs, setState, derived values) are packed by the caller into one object and passed in, typed as `Pick<ModelDeps, …>` — the field list was derived by AST scanning, not hand-copied. The function body is unchanged by a single character: it begins by destructuring those 33 names back into local variables, and below is the implementation moved over as is.

## Boundary

It only translates and dispatches "op → edit instruction". It writes nothing outside React state and draws nothing. Registration of undo / redo and snapshot refresh remain the job of the model-side callbacks.
