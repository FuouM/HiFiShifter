# DockInlineRename.tsx

Source: `frontend/src/components/dock/DockInlineRename.tsx`

Inline rename input — shared by dock tabs and floating title bars.

## Interaction conventions

Same principles as inline renaming of timeline clip names:

- On entering edit mode, the current custom title is prefilled and fully selected: typing overwrites everything, clicking allows partial edits.
- Enter commits, Esc cancels, clicking outside the input = commit. The commit listener uses a **capture-phase** window `pointerdown`, not blur — blur is unreliable in portal/unmount scenarios (same conclusion as `DockTabMenu`'s RenameInput).
- Committing an empty string = clear the custom title: the panel falls back to the "derived from content" title (`renameForm` clears the title on an empty string).
- The input swallows its own pointerdown / keydown / dblclick: the tab's drag start, double-click and keyboard model must not be interrupted by the edit state.
