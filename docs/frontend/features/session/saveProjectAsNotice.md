# saveProjectAsNotice.ts

Source: `frontend/src/features/session/saveProjectAsNotice.ts`

The notice channel for "Save As" failures.

## Why a bus is needed

The menu sub-items of three formats, three bindable shortcuts, `project.saveAs` and "unsaved → save as" share the same thunk. A failure must become a readable notice, and the only owner of the status-bar notice slot is `App`; letting each call site `catch` on its own would copy the same mapping four times, and also miss the keyboard channel (where there is no component to display anything).

So the thunk publishes only an **error code**, and the wording stays in `App` (where `tf` and the status bar are).

## Why not a Redux slice

It does not describe application state; it is just a one-time event. Writing it to the store would force consumers to clear it after rendering, adding a timing layer; the subscriber set is the same paradigm as the same-window lightweight event bus.
