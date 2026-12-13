# ProjectLibrarySheet.tsx

Source: `frontend/src/components/layout/ProjectLibrarySheet.tsx`

Project library: the mobile entry for "Open project".

## Why a new surface is needed

Mobile "save / open" used to be **asymmetric**: saving wrote to a hard-coded fixed directory, while opening required the user to find a `.hshp` through SAF by themselves. Users cannot see that fixed directory, so neither "where did my saved project go" nor "which file should I open" could be answered — this is not "hard to use", it is a **wrong model**: a project on a phone is not "a file" but "an entry in a library".

## Why `AppDialog` rather than a hand-drawn bottom sheet

Modal surfaces must go through the shared shell (`src/ui/interactionCoverage.test.ts` blocks hand-written `fixed inset-0`): the scroll contract, focus trap, Esc / outside click and safe-area yielding are all handled by the shell, and a hand-drawn one inevitably misses several of them — and the missed ones are exactly the source of "a popup on the phone can't be closed / is covered by the gesture bar".

## Why the list does not parse project contents

Unpacking 20 MessagePack projects of several MB each takes 1–2 seconds. The name is the file name and the time is the mtime — all three fields come from directory metadata (see the backend `project_library_entries`), so 20 projects produce results within 200 ms.
