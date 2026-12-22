# useDetachedKeybindingAction.ts

Source: `frontend/src/features/keybindings/useDetachedKeybindingAction.ts`

Shortcut executor for detached windows.

useKeybindings only recognizes "what was pressed" inside the window; most real side effects belong to the main window (playback, project, tracks, export, ...). Commands are split into three classes here:

1. Edits this window can complete itself: parameter blocks / parameter lines / the editor's local Clipboard events;
2. Timeline operations: sent back to main through windowEventBridge;
3. All other actions: also sent back to main's handleKeybindingAction, which routes by sourceSurface; this way the detached window does not own a business implementation that diverges from the main window.

In the layout only maximize is meaningful in a satellite window; toggleFloat / newPanel / dissolve would move a form out of this window or change the main window's layout, so they are explicitly rejected and the caller is asked to show a notice.
