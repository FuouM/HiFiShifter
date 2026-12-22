# focusSurface.ts

Source: `frontend/src/features/uiFocus/focusSurface.ts`

focusSurface.ts — the single source of truth for the active editing surface (activeSurface)

The basis for ruling ownership of clipboard-style editing shortcuts (Ctrl+C/X/V, Ctrl+A, ...): whichever editing surface the user's last pointerdown landed on owns these keys — consistent with the DAW convention of "the last clicked editor context"; clicking outside the surfaces (the playback bar, floating tool windows, dialogs, etc.) does not change ownership, so the editing context is preserved.

## Why not rely on document.activeElement

The timeline / track column deliberately `preventDefault` in pointerdown to manage focus themselves (and the surface has no tabIndex), so after clicking them DOM focus stays on the previous focusable element (such as the parameter editor scroller); routing by it would send the event to the wrong executor — this is the root cause of the copy/cut/paste conflict between the parameter editor and the timeline.

## Why listen on document in the capture phase

Capture fires at the very front of the propagation chain and is naturally immune to a child element's preventDefault / stopPropagation, so no click escapes resolution.
