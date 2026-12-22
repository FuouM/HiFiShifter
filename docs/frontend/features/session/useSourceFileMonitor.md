# useSourceFileMonitor.ts

Source: `frontend/src/features/session/useSourceFileMonitor.ts`

Source-file monitor hook: detects whether imported media source files were modified or deleted externally, and holds all the state and actions of the "recapture missing media" dialog.

## Why a separate hook

This logic used to be inlined in the 4.4k-line `AppInner` of `App.tsx` (5 refs + 3 states + 1 focus listener + 15 callbacks), the largest single concern in the assembly function. After extraction `AppInner` keeps only one line of wiring; the dialog itself is in `components/layout/AppDialogs.tsx`, and the pure functions (merge / normalize / reset) are in `sourceFileChanges.ts`.

## When it triggers

When the window regains focus, and right after the project/import content has just been replaced (the latter does not depend on focus — e.g. when a project is opened from the command line at startup the window may stay focused throughout).
