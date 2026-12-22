# focusRouting.ts

Source: `frontend/src/features/keybindings/focusRouting.ts`

focusRouting.ts — focus-aware routing of shortcuts (core of conflict resolution)

## Design goal

Shortcuts of different "focus domains / scopes" may share the same keys in good faith, and the current focus decides the intended edit target — the same idea as copy/paste (clip.copy and pianoRoll.copy share Ctrl+C, with parameter-editor focus giving priority to parameter paste).

## Matching order (when one key event hits several bindings)

0. Scoped actions active inside the current focus domain (e.g. the paramEditorSelect action under the parameter editor's selection family; the trackHeaderFocus action inside the track header) — highest priority.
   0.5. Shared actions in the selection family's block sub-mode: paramEditorSelect can still execute standard parameter commands such as copy, paste, initialize, transpose, but ranks below the block-specific paramEditorBlock.
1. Global (no scopedContext) actions — e.g. track.add / clip.* / edit.*.
2. Scoped actions of other focus domains — only as a fallback when there is no better match (e.g. pressing Ctrl+D on the timeline still works when the track-header-specific track.clone is the only match).
   Infinity. Hard exclusion: scopes that must explicitly not respond under the current focus domain (paramEditorSelect responds only under the parameter editor's selection family; quickSearch / pianoRollVibratoDrag are taken over by their own popups and drag surfaces).

This way two operations whose bindings have the same key but different scopes no longer "preempt" each other, and are not blocked by conflict detection at assignment time either (see the scope rules of keybindingsSlice.findConflicts).
