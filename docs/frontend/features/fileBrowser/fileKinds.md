# fileKinds.ts

Source: `frontend/src/features/fileBrowser/fileKinds.ts`

File kind detection — the extension whitelists and the single source of "what kind of file is this".

## Why a separate module

These whitelists used to exist only in `FileBrowserPanel.tsx`, and `QuickSearchPopup.tsx` copied its own `AUDIO_EXTENSIONS`. Once two lists drift, the same file gets two answers: "draggable in the file browser" but "not found in quick search" — exactly the trap this project fell into with `.hshp-bak` (drag-drop admission inconsistent with the panel whitelist).

Now the lists exist in one place: the panel, quick search and the context menu all take them from here.

## Alignment with the backend

`MIDI_EXTENSIONS` must match drag-drop admission (`timeline/dnd.ts`) and the backend `SUPPORTED_MIDI_EXTS`; `PROJECT_EXTENSIONS` must contain the same `-bak` backup suffixes as drag-drop admission. When adding a format, change all three places together.
