# useBrowserDefaultGuards.ts

Source: `frontend/src/hooks/useBrowserDefaultGuards.ts`

Browser default-behavior guards: Ctrl/Cmd+F/P/G (find/print), Ctrl+R reload, page-zoom keys, Ctrl+wheel zoom (including touchpad pinch dispatch), native context menu, native text selection/drag, middle-button auto-scroll, Alt click.

## Why it was extracted into a hook

This group of guards used to live only in the main window's AppInner — but detached windows (detached.html, another JS context) are also WebView pages, and exactly the same default behaviors exist there: Ctrl+wheel zooms the page, F5 reloads, right click pops a native menu. Extracting it lets both entry points mount it, so behavior no longer diverges.

## Why everything is preventDefault without stopping propagation

Only preventDefault is called: custom in-app logic based on the same event (shortcuts, right-button drag, zoom wheel) still receives the event.

## Linux right-click timing

WebKitGTK emits contextmenu on right-button **press** (the Windows semantic is on release). On Linux it is held back first and replayed on pointerup — local right-drag handlers that preventDefault/stopPropagation themselves still fully control their own flow.
