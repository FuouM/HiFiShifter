# rightDragContextMenuGuard.ts

Source: `frontend/src/utils/rightDragContextMenuGuard.ts`

Global guard: "the end of a right-button drag must not pop up a menu".

## The problem to fix

After a right-button drag in any place (box-selecting audio blocks inside the timeline, right-drag curve adjusting in the parameter editor, etc.), moving the pointer to **another surface** (the track header on the left, the timeline ruler, the parameter editor ruler) and releasing the right button pops up **that surface's** context menu.

## Root cause: the menu is decided by "the element under the pointer at release", while the suppression marker covers only the surface that started the gesture

Windows/WebView2 dispatches `contextmenu` only when the right button is **released**, and its target is the element under the release position — i.e. the surface that was swept over. Each initiator had installed its own suppression (the timeline kernel's `suppressNextContextMenu` attached to the track-area container, the parameter editor's `suppressOnce` attached to window and living only until `setTimeout(0)`), but:

- listeners scoped to a container do not receive events that land in a sibling subtree (ruler / track header);
- a listener torn down by `setTimeout(0)` loses, on Linux/WebKitGTK, to the `setTimeout(0)` **re-dispatch** of `flushLinuxDeferredContextMenu` in App.tsx (the same macrotask queue; teardown runs before the re-dispatch), so the suppression fails.

## Why intercept uniformly at the window capture phase

The propagation order of `contextmenu` is window → document → … → target. `stopImmediatePropagation` at the window capture phase blocks both the document-level handling in App.tsx and the target surface's React handlers — independent of which component started the gesture, so this guard is **cross-surface**, and each surface does not need to add its own check.

## How the gate closes (why no timer)

The guard is "armed" at the end of the drag; a hit swallows once and disarms; **the next `pointerdown` disarms unconditionally**. The event sequence of a right-drag is pointerdown → pointermove… → pointerup → contextmenu, so "from the ending to the next press" is exactly the one event to swallow; and the right click with which the user afterwards truly wants to open a menu necessarily passes through pointerdown first (disarming), and is not swallowed by mistake. This is more deterministic than a time window: it does not depend on when the platform dispatches `contextmenu` (dispatch on press / on release / delayed re-dispatch are all covered), and there is no race of running ahead of `setTimeout(0)`.
