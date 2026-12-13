# gestureFocusGuard.ts

Source: `frontend/src/utils/gestureFocusGuard.ts`

gestureFocusGuard — the global "gesture cancel on focus loss" registry.

All drag endings in the timeline hang only on window pointerup/pointercancel. When the user switches focus away in the middle of a drag (Alt+Tab to the desktop / another program, minimising, etc.) and releases the mouse **outside the window**, WebView2 (Chromium) usually does not dispatch pointerup/pointercancel back to this window → end() never runs → after switching back the drag state is stuck (dragRef left dangling, interaction lock and backend undo group leaked, snap highlight / hover ring / drag overlay and body cursor frozen).

This module provides a lazily mounted global blur/visibilitychange listener: at start each gesture registers its event-independent finisher `finish()` (registerDragAbort), and on focus loss they are called uniformly (idempotent, exceptions isolated one by one). After triggering, each gesture's finish() takes exactly the same ending path as pointerup/pointercancel (commit the current value, close the undo group, return the interaction lock, clean up listeners), so the undo stack is not frozen.

## Why it lives in `utils/`

It is a **general** mechanism: the timeline kernel, ruler, track header, piano roll, docking system (tabs / floating windows / splitters) and notebook nodes each have a gesture of "attach pointermove on window after pressing", and all of them must be wired into this layer. Under a shared directory, each subsystem references it without reaching into another subsystem's directory.

Precedent: the piano roll's usePianoRollInteractions (activePointerGestureEndRef + window blur / visibilitychange ending).
